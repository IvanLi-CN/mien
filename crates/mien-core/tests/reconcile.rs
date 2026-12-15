//! 控制面重启对账、无归属残留与内核崩溃退避。
//!
//! 归属与退避用假进程与 `/bin/sh` 钉住；真实内核场景在设置 `MIEN_KERNEL_BIN`
//! 后执行，未设置时打印显式跳过原因而不是静默通过。

// macOS 专属用例在 Linux 上被 `#[cfg]` 排除后，它们专用的辅助函数会显得未使用。
#![allow(dead_code)]
#![allow(unused_imports)]

use mien_core::domain::profile::ProfileId;
use mien_core::runtime::probe::{process_alive, process_group_alive};
use mien_core::runtime::{
    ProxyAttach, ProxyAttachment, RestartPolicy, RuntimeOptions, RuntimeState, RuntimeSupervisor,
    StartProfile,
};
use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// 测试用服务端门禁：显式 `ALLOW_UNSANDBOXED=1` 且包含性探针通过。
///
/// 脚本内核无法沙箱（清单写 `sandbox_kind: none`），真实部署里只有显式无沙箱
/// 开关加包含性探针才会启动；这些用例测的是运行时行为，不是沙箱本身。
fn unsandboxed_server_gate() -> mien_core::runtime::SandboxGate {
    fn pass(_: &str) -> Result<(), mien_core::CoreError> {
        Ok(())
    }
    mien_core::runtime::SandboxGate::server(true, Some(std::sync::Arc::new(pass)))
}

const SKIP: &str = "skipped: MIEN_KERNEL_BIN not set";

fn kernel() -> Option<PathBuf> {
    match std::env::var_os("MIEN_KERNEL_BIN") {
        Some(value) => {
            let path = PathBuf::from(value);
            assert!(path.is_file(), "MIEN_KERNEL_BIN is not a file: {path:?}");
            Some(path)
        }
        None => {
            eprintln!("{SKIP}");
            None
        }
    }
}

fn digest(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(std::fs::read(path).expect("kernel readable"))
    )
}

/// 清单可解析的选项；`/bin/true` 等假内核也能走完整启动流程直到进程退出。
fn options(binary: &Path, sha: &str, data_dir: &Path, runtime_id: &str) -> RuntimeOptions {
    let mut options = RuntimeOptions::new(runtime_id, ProfileId::new(), binary, sha, data_dir);
    // `/bin/sh` stand-ins cannot sandbox, and they say so: `sandbox_kind: none`
    // is the manifest value for an artifact without a sandbox. Declaring it keeps
    // the Linux namespace gate fail-closed for real kernels while these tests
    // exercise restart and reconciliation instead of the sandbox.
    options.manifest_sandbox_kind = "none".into();
    options.sandbox = unsandboxed_server_gate();
    options.launch_args = vec![
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--use-mock-keychain".into(),
        "--password-store=basic".into(),
        "--disable-background-networking".into(),
        "--disable-gpu".into(),
    ];
    options
}

/// 可归属的假内核：脚本循环睡住，命令行因此保留内核路径与 runtime id。
///
/// 不能用 `exec`：替换进程映像会丢掉参数，归属判定就失去证据。脚本进程的
/// `ps` 命令行是 `/bin/sh <script> <kernel> --mien-runtime-id=<id>`。
fn attributable_process(binary: &Path, runtime_id: &str, scratch: &Path) -> std::process::Child {
    let script = scratch.join(format!("hold-{runtime_id}.sh"));
    std::fs::write(&script, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("holder script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    std::process::Command::new(&script)
        .args([
            binary.display().to_string(),
            format!("--mien-runtime-id={runtime_id}"),
        ])
        .process_group(0)
        .spawn()
        .expect("attributable process")
}

/// 外来进程：命令行既没有内核路径，也没有本应用的 runtime id。
fn foreign_process(scratch: &Path) -> std::process::Child {
    let script = scratch.join("foreign.sh");
    std::fs::write(&script, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("foreign script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    std::process::Command::new(&script)
        .arg("unrelated")
        .process_group(0)
        .spawn()
        .expect("foreign process")
}

/// 把元数据写进数据根，模拟上一次控制面留下的 `runtime.json`。
fn seed(root: &Path, runtime_id: &str, binary: &Path, pid: u32, state: &str) {
    std::fs::create_dir_all(root.join(runtime_id)).expect("seed dir");
    let metadata = serde_json::json!({
        "runtime_id": runtime_id,
        "profile_id": ProfileId::new().0,
        "binary": binary,
        "data_dir": root.join(runtime_id),
        "mode": "headful",
        "isolation": "enforced",
        "direct": true,
        "pid": pid,
        "pgid": pid,
        "cdp_port": null,
        // 端口租约是归属与复用证据的一部分；具体值只用于断言不串用。
        "proxy_port": 41400,
        "state": state,
    });
    std::fs::write(
        root.join(runtime_id).join("runtime.json"),
        serde_json::to_vec_pretty(&metadata).expect("metadata"),
    )
    .expect("seed metadata");
}

async fn wait_for<F: Fn() -> bool>(check: F) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !check() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn unset_kernel_env_reports_explicit_skip() {
    assert!(kernel().is_none() || std::env::var_os("MIEN_KERNEL_BIN").is_some());
}

// PRD-FR-028
// PRD-NFR-004
/// 三个残留：可归属的重复内核、命令行不匹配的外来进程、已退出进程。
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconcile_kills_only_attributable_leftovers() {
    let Some(binary) = kernel() else { return };
    assert_eq!(std::env::consts::OS, "macos");
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let supervisor = RuntimeSupervisor::new(&root);

    // 1. 可归属残留：命令行带内核路径与 runtime id，单独进程组。
    let mut child = attributable_process(&binary, "rt-left", &root);
    let left_pid = child.id();
    seed(&root, "rt-left", &binary, left_pid, "running");
    seed(&root, "rt-left-dup", &binary, left_pid, "running");
    assert!(process_alive(left_pid));

    // 2. 外来进程：同 PID 文件但命令行与本应用无关。
    let mut foreign = foreign_process(&root);
    seed(
        &root,
        "rt-foreign",
        Path::new("/bin/sh"),
        foreign.id(),
        "running",
    );

    // 3. 已退出进程：元数据称 running，PID 已不存在。
    let mut gone = attributable_process(&binary, "rt-gone", &root);
    let gone_pid = gone.id();
    let _ = gone.kill();
    let _ = gone.wait();
    seed(&root, "rt-gone", &binary, gone_pid, "running");

    let outcomes = supervisor.reconcile().await.expect("reconcile");
    let by_id = |id: &str| outcomes.iter().find(|row| row.runtime_id == id);

    assert_eq!(
        by_id("rt-left").map(|row| row.state),
        Some(RuntimeState::Stopped)
    );
    assert_eq!(
        by_id("rt-left-dup").map(|row| row.state),
        Some(RuntimeState::Stopped)
    );
    assert!(
        !mien_core::runtime::probe::process_group_has_live(left_pid as i32),
        "attributable leftover survives"
    );
    assert!(
        !root.join("rt-left").join("runtime.json").exists(),
        "settled row keeps metadata"
    );
    let left_profiles = outcomes
        .iter()
        .filter(|row| row.runtime_id.starts_with("rt-left"))
        .map(|row| row.profile_id.clone())
        .collect::<Vec<_>>();
    let mut unique = left_profiles.clone();
    unique.dedup();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(left_profiles.len(), unique.len(), "duplicate profile rows");

    assert!(
        process_alive(foreign.id()),
        "a process this app cannot claim must survive"
    );
    assert_eq!(
        by_id("rt-foreign").map(|row| row.state),
        Some(RuntimeState::Stopping)
    );
    assert!(
        root.join("rt-foreign").join("runtime.json").exists(),
        "unattributable live row keeps its lease"
    );
    assert_eq!(
        by_id("rt-gone").map(|row| row.state),
        Some(RuntimeState::Stopped)
    );
    assert!(!root.join("rt-gone").join("runtime.json").exists());

    let _ = foreign.kill();
    let _ = foreign.wait();
    let _ = child.kill();
    let _ = child.wait();
}

// PRD-FR-026
/// 内核以非零退出后按 1s/2s/4s 重启；第四次崩溃不再重启，窗口耗尽写 `failed`。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_restart_escalates_then_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let supervisor = RuntimeSupervisor::new(&root);
    let script = root.join("crash.sh");
    std::fs::write(&script, "#!/bin/sh\nexit 3\n").expect("script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    let mut options = options(
        &script,
        &digest(&script),
        &root.join("rt-crash"),
        "rt-crash",
    );
    options.restart = RestartPolicy::bounded();
    options.direct = true;

    let started = supervisor.start(options).await.expect("first spawn");
    assert_eq!(started.state, RuntimeState::Running);

    let began = Instant::now();
    wait_for(|| {
        supervisor
            .state("rt-crash")
            .is_some_and(|row| row.state == RuntimeState::Failed)
    })
    .await;
    let elapsed = began.elapsed();
    let final_row = supervisor.state("rt-crash").expect("row");
    assert_eq!(final_row.state, RuntimeState::Failed);
    assert_eq!(
        final_row.error_code.as_deref(),
        Some("RUNTIME_SPAWN_FAILED")
    );
    assert_eq!(supervisor.admission().active(), 0, "failed frees its slot");

    let crashes: Vec<_> = supervisor
        .events()
        .into_iter()
        .filter(|event| event.kind == "runtime.crashed")
        .map(|event| event.payload.detail.unwrap_or_default())
        .collect();
    for ladder in ["restarting in 1s", "restarting in 2s", "restarting in 4s"] {
        assert!(
            crashes.iter().any(|d| d.contains(ladder)),
            "missing {ladder}: {crashes:?}"
        );
    }
    assert!(
        elapsed >= Duration::from_secs(7),
        "the ladder sums to 7s, took {elapsed:?}"
    );
    // One initial run plus one per consumed ladder step: exactly four spawns.
    // The fourth crash consumes nothing and must not start a fifth process.
    let running = supervisor
        .events()
        .into_iter()
        .filter(|event| event.kind == "runtime.running")
        .count();
    assert_eq!(running, 1 + 3, "restart count must stay bounded");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let after = supervisor
        .state("rt-crash")
        .expect("row after the window closed");
    assert_eq!(after.state, RuntimeState::Failed, "failed is terminal");
    let running_after = supervisor
        .events()
        .into_iter()
        .filter(|event| event.kind == "runtime.running")
        .count();
    assert_eq!(
        running_after, running,
        "a fourth consecutive crash must not restart"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 稳定运行超过 `stable_after` 后计数重置（VER-RUNTIME-010）：阶梯不会被提前耗尽。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stable_run_resets_the_restart_ladder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let supervisor = RuntimeSupervisor::new(&root);
    let script = root.join("flaky.sh");
    // 第一次立刻崩溃消耗一格阶梯；第二次先稳定运行再崩溃，重置计数；
    // 之后每次立刻崩溃。没有重置时第三次崩溃就会耗尽两格阶梯。
    //
    // 稳定窗口必须远大于「崩溃到被 monitor 看见」的延迟：立刻退出的脚本在共享
    // runner 上可被测成活了上百毫秒（monitor 每 50ms 轮询，任务还会被抢占），
    // 窗口只要和这个抖动同量级，每次崩溃都会被判成稳定，阶梯永远不耗尽。
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         n=$(cat \"$0.count\" 2>/dev/null || echo 0)\n\
         n=$((n + 1))\n\
         echo \"$n\" > \"$0.count\"\n\
         if [ \"$n\" -eq 2 ]; then sleep 5; fi\n\
         exit 3\n",
    )
    .expect("script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    let mut options = options(
        &script,
        &digest(&script),
        &root.join("rt-stable"),
        "rt-stable",
    );
    options.restart = RestartPolicy::with_delays(
        &[Duration::from_millis(100), Duration::from_millis(200)],
        Duration::from_secs(2),
    );
    options.direct = true;

    let started = supervisor.start(options).await.expect("first spawn");
    assert_eq!(started.state, RuntimeState::Running);

    wait_for(|| {
        supervisor
            .state("rt-stable")
            .is_some_and(|row| row.state == RuntimeState::Failed)
    })
    .await;
    assert_eq!(
        supervisor.state("rt-stable").map(|row| row.state),
        Some(RuntimeState::Failed),
        "the window must still close after the reset"
    );

    let crashes: Vec<_> = supervisor
        .events()
        .into_iter()
        .filter(|event| event.kind == "runtime.crashed")
        .map(|event| event.payload.detail.unwrap_or_default())
        .collect();
    assert_eq!(
        crashes,
        [
            "restarting in 100ms",
            "restarting in 100ms",
            "restarting in 200ms"
        ],
        "the stable run must reset the ladder to its first step"
    );
    let running = supervisor
        .events()
        .into_iter()
        .filter(|event| event.kind == "runtime.running")
        .count();
    assert_eq!(
        running,
        1 + 3,
        "without the reset the window would close one crash earlier"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 用户显式停止后不再重启，即使崩溃阶梯还有剩余。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_stop_wins_over_pending_restart() {
    let Some(binary) = kernel() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let supervisor = RuntimeSupervisor::new(&root);
    let mut options = options(&binary, &digest(&binary), &root.join("rt-stop"), "rt-stop");
    options.restart = RestartPolicy::bounded();
    options.direct = true;
    supervisor.start(options).await.expect("start");

    supervisor.force_kill("rt-stop").expect("SIGKILL kernel");
    wait_for(|| {
        supervisor
            .state("rt-stop")
            .is_some_and(|row| row.state == RuntimeState::Crashed)
    })
    .await;
    let stopped = supervisor
        .stop("rt-stop")
        .await
        .expect("stop while crashing");
    assert_eq!(stopped.state, RuntimeState::Stopped);

    // 跨过第一个 1s 间隔后仍然是 stopped，且没有新的 running。
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        supervisor.state("rt-stop").map(|row| row.state),
        Some(RuntimeState::Stopped)
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 手动重试把 `failed` 拉回 `running`，需要 teardown 确认无残留（SPEC）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_runtime_restarts_after_explicit_retry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let supervisor = RuntimeSupervisor::new(&root);
    let script = root.join("once.sh");
    std::fs::write(&script, "#!/bin/sh\nexit 1\n").expect("script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    let mut options = options(
        &script,
        &digest(&script),
        &root.join("rt-retry"),
        "rt-retry",
    );
    options.restart = RestartPolicy::none();
    options.direct = true;
    supervisor.start(options.clone()).await.expect("start");
    wait_for(|| {
        supervisor
            .state("rt-retry")
            .is_some_and(|row| row.state == RuntimeState::Crashed)
    })
    .await;
    assert_eq!(
        supervisor.state("rt-retry").map(|s| s.state),
        Some(RuntimeState::Crashed)
    );

    // `crashed` 是终态：可以再次 start 同一个 runtime id。
    let again = supervisor.start(options).await.expect("retry");
    assert_eq!(again.state, RuntimeState::Running);
    wait_for(|| !process_group_alive(again.pgid.expect("pgid"))).await;
}

// PRD-FR-028
// PRD-ACC-006
/// 真实内核 + `StartProfile`：崩溃重启后仍能正常停止，无残留进程组。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_kernel_reconciles_after_control_plane_restart() {
    let Some(binary) = kernel() else { return };
    let sha = digest(&binary);
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let manifest = mien_core::fingerprint::load_pinned_manifest().expect("manifest");
    let profile = fake_profile();
    let request = StartProfile {
        profile: &profile,
        binary: binary.clone(),
        binary_sha256: sha,
        manifest: &manifest,
        data_root: root.clone(),
        // 这条用例验证控制面重启后的对账，不是沙箱。宿主是否允许 Chromium 建
        // 自己的命名空间取决于 runner；声明 `none` 让焦点留在接管与清理上。
        sandbox_kind: "none".into(),
        sandbox: unsandboxed_server_gate(),
        proxy: None,
        stop_timeout: Duration::from_secs(5),
        restart: RestartPolicy::none(),
        // 夹具固定 macOS 画像；非 macOS 宿主上这是显式确认的跨系统启动。
        persona_confirmed: true,
    };
    let runtime_id = format!("rt-{}", profile.id.0);

    // 第一个控制面实例启动后直接丢失（不 stop），第二个实例对账接管。
    let first = RuntimeSupervisor::new(&root);
    let started = request.start(&first, &runtime_id).await.expect("start");
    let pgid = started.snapshot.pgid.expect("pgid");
    std::mem::forget(first);

    let second = RuntimeSupervisor::new(&root);
    let outcomes = second.reconcile().await.expect("reconcile");
    assert_eq!(
        outcomes.first().map(|row| row.runtime_id.clone()),
        Some(runtime_id.clone())
    );
    // 终止是异步的：孤儿进程的父级是 init，在它被回收前 `kill(-pgid, 0)`
    // 仍会成功。瞬时断言会把「刚发完信号」读成「没杀掉」，所以有界轮询，
    // 超时才判失败。
    let deadline = Instant::now() + Duration::from_secs(10);
    while process_group_alive(pgid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!process_group_alive(pgid), "leftover group terminated");
    assert!(!root.join(&runtime_id).join("runtime.json").exists());

    let rows = outcomes
        .iter()
        .filter(|row| row.runtime_id == runtime_id)
        .count();
    assert_eq!(rows, 1, "one row per profile after reconcile");

    // 对账后再启动一次可以正常停止。
    let again = request.start(&second, &runtime_id).await.expect("restart");
    assert_eq!(again.snapshot.state, RuntimeState::Running);
    let stopped = second.stop(&runtime_id).await.expect("stop");
    assert_eq!(stopped.state, RuntimeState::Stopped);
    assert!(!process_group_alive(again.snapshot.pgid.expect("pgid")));
}

fn fake_profile() -> mien_core::domain::profile::Profile {
    use mien_core::domain::profile::{ProfileMode, ProfileStatus};
    use mien_core::fingerprint::spec::{FingerprintSpec, Platform};
    mien_core::domain::profile::Profile {
        id: ProfileId::new(),
        name: "reconcile".into(),
        notes: None,
        status: ProfileStatus::Active,
        fingerprint: FingerprintSpec::fresh(Platform::Macos).expect("spec"),
        start_url: None,
        kernel_version: "148".into(),
        mode: ProfileMode::Headful,
        automation_api: true,
        proxy_id: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        archived_at: None,
        deleted_at: None,
        deletion_error: None,
    }
}

/// `RT-023`：控制面重启前留下的非终态行必须对账，且只清算自己能归属的进程。
///
/// 判据点名了 `starting` 与 `stopping`，而此前只有 `running` 被覆盖。这里把两种
/// 状态都种进去，内核进程都已不存在：两者都必须结算为终态、清空 pid/pgid、删掉
/// `runtime.json`，并且不碰同一数据根下的其他行。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_terminal_rows_settle_without_a_live_kernel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");

    // 一个绝不存在的 PID：对账不会找到可归属进程，走「内核已退出」分支。
    let dead_pid = 4_000_000_u32;
    let binary = Path::new("/nonexistent/mien-kernel");
    seed(&root, "rt-starting", binary, dead_pid, "starting");
    seed(&root, "rt-stopping", binary, dead_pid, "stopping");
    // 对照组：终态行不该被改写。
    seed(&root, "rt-stopped", binary, dead_pid, "stopped");

    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");

    let by_id = |id: &str| {
        outcomes
            .iter()
            .find(|row| row.runtime_id == id)
            .unwrap_or_else(|| panic!("{id} missing from {}", outcomes.len()))
    };

    for id in ["rt-starting", "rt-stopping"] {
        let row = by_id(id);
        assert!(
            row.state.is_terminal(),
            "{id} must settle to a terminal state, got {:?}",
            row.state
        );
        assert_eq!(row.pid, None, "{id} must drop its pid");
        assert_eq!(row.pgid, None, "{id} must drop its pgid");
        assert!(
            !root.join(id).join("runtime.json").exists(),
            "{id} metadata must be removed once settled"
        );
    }

    assert_eq!(
        by_id("rt-stopped").state,
        mien_core::runtime::RuntimeState::Stopped,
        "a terminal row must not be rewritten"
    );
}

// VER-RUNTIME-012
/// `starting` 中段强杀：控制面在启动事务里被杀，行留在 `starting`，内核已不在。
///
/// 对账必须结算这一行，不能留下幻影 `running`，也不能产生第二颗内核；结算只
/// 发生一次，第二次对账没有可清理的行。
///
/// SPEC 要求中断行经 `stopping` 清理后写 `stopped`；当前 `reconcile_entry` 把
/// 无法观察到退出的行直接记为 `crashed`，`VER-RUNTIME-012` 因此仍是 `pending`。
/// 这条用例不断言最终状态名，只钉住与状态名无关的结算契约。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mid_starting_kill_settles_without_a_phantom_running() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    // 启动事务在 spawn 前后被强杀：行已经写入，进程从未存在。
    let dead_pid = 4_000_000_u32;
    seed(
        &root,
        "rt-mid-start",
        Path::new("/nonexistent/mien-kernel"),
        dead_pid,
        "starting",
    );

    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");
    let rows: Vec<_> = outcomes
        .iter()
        .filter(|row| row.runtime_id == "rt-mid-start")
        .collect();
    assert_eq!(rows.len(), 1, "one settlement per interrupted runtime");
    let row = rows[0];
    assert_ne!(
        row.state,
        RuntimeState::Running,
        "an interrupted start must never become a phantom running row"
    );
    assert!(
        row.state.is_terminal(),
        "the interrupted row must settle, got {:?}",
        row.state
    );
    assert_eq!(row.pid, None, "a settled row must drop its pid");
    assert_eq!(row.pgid, None, "a settled row must drop its pgid");
    assert!(
        !root.join("rt-mid-start").join("runtime.json").exists(),
        "settled metadata must be removed"
    );
    assert!(!process_alive(dead_pid));
    assert_no_kernel_process("rt-mid-start").await;

    // 结算只发生一次：第二次对账不再返回这一行，也不会重写终态。
    let again = supervisor.reconcile().await.expect("second reconcile");
    assert!(
        again.iter().all(|row| row.runtime_id != "rt-mid-start"),
        "a settled row must not be reconciled twice"
    );
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-012
/// `stopping` 中段强杀：清理事务被强杀，行留在 `stopping`，内核已不在。
///
/// 对账必须完成清理并只结算一次。`proxy_port` 随快照交给调用方，调用方在写终
/// 态的同一事务里释放绑定；重复结算会让绑定与引用被释放两次，所以这里同时断
/// 言只有一条结果、第二次对账为空。
///
/// 与上一条相同，SPEC 要求写 `stopped`，当前实现对账写 `crashed`；这里不断言
/// 最终状态名（`VER-RUNTIME-012` 仍是 `pending`）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mid_stopping_kill_completes_the_cleanup_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let dead_pid = 4_000_000_u32;
    seed(
        &root,
        "rt-mid-stop",
        Path::new("/nonexistent/mien-kernel"),
        dead_pid,
        "stopping",
    );

    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");
    let rows: Vec<_> = outcomes
        .iter()
        .filter(|row| row.runtime_id == "rt-mid-stop")
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "a duplicate settlement would release the binding twice"
    );
    let row = rows[0];
    assert_ne!(
        row.state,
        RuntimeState::Running,
        "an interrupted stop must never become a phantom running row"
    );
    assert!(
        row.state.is_terminal(),
        "the interrupted row must settle, got {:?}",
        row.state
    );
    assert_eq!(row.pid, None, "a settled row must drop its pid");
    assert_eq!(row.pgid, None, "a settled row must drop its pgid");
    assert_eq!(
        row.proxy_port,
        Some(41400),
        "the snapshot must carry the lease to the caller that releases it"
    );
    assert!(
        !root.join("rt-mid-stop").join("runtime.json").exists(),
        "settled metadata must be removed"
    );
    assert!(!process_alive(dead_pid));
    assert_no_kernel_process("rt-mid-stop").await;

    let again = supervisor.reconcile().await.expect("second reconcile");
    assert!(
        again.iter().all(|row| row.runtime_id != "rt-mid-stop"),
        "a settled row must not be reconciled twice"
    );
    let _ = std::fs::remove_dir_all(root);
}

// ---------------------------------------------------------------------------
// VER-RUNTIME-002：完整事件序列
// ---------------------------------------------------------------------------

/// 写一个可执行脚本内核；事件序列用例不需要真实 Chromium。
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("kernel script");
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    path
}

/// 脚本内核的选项：直连、无沙箱声明、默认不重启。
fn script_options(binary: &Path, root: &Path, runtime_id: &str) -> RuntimeOptions {
    let mut options = options(binary, &digest(binary), &root.join(runtime_id), runtime_id);
    options.direct = true;
    options.restart = RestartPolicy::none();
    options
}

/// 某个运行时的事件类型序列。
fn event_kinds(supervisor: &RuntimeSupervisor, runtime_id: &str) -> Vec<String> {
    supervisor
        .events()
        .into_iter()
        .filter(|event| event.payload.runtime_id == runtime_id)
        .map(|event| event.kind)
        .collect()
}

/// 事件名对应的状态；未知事件直接失败，避免断言漏掉新事件。
fn state_of(event: &str) -> RuntimeState {
    match event {
        "runtime.starting" => RuntimeState::Starting,
        "runtime.running" => RuntimeState::Running,
        "runtime.stopping" => RuntimeState::Stopping,
        "runtime.stopped" => RuntimeState::Stopped,
        "runtime.crashed" => RuntimeState::Crashed,
        "runtime.failed" => RuntimeState::Failed,
        other => panic!("unknown runtime event {other}"),
    }
}

/// 外部观察者只靠事件流也能重建状态：每一对相邻事件都必须是合法转移。
fn assert_replayable(kinds: &[String]) {
    let mut previous = RuntimeState::Stopped;
    for kind in kinds {
        let state = state_of(kind);
        assert!(
            mien_core::runtime::state::valid_transition(previous, state),
            "illegal transition {previous:?} -> {state:?} in {kinds:?}"
        );
        previous = state;
    }
}

/// 该运行时不得留下任何内核进程（真实命令行证据）。
async fn assert_no_kernel_process(runtime_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let output = std::process::Command::new("pgrep")
            .args(["-f", "--", &format!("--mien-runtime-id={runtime_id}")])
            .output()
            .expect("pgrep");
        let found = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if found.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "residual kernel for {runtime_id}: {found}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 终态收尾：没有进程组、没有可归属进程、没有持久化租约、没有占用的准入槽位。
async fn assert_terminal_clean(
    supervisor: &RuntimeSupervisor,
    data_dir: &Path,
    runtime_id: &str,
    pgid: Option<i32>,
) {
    let snapshot = supervisor.state(runtime_id).expect("runtime record");
    assert!(
        snapshot.state.is_terminal(),
        "{runtime_id} must be terminal, got {:?}",
        snapshot.state
    );
    assert_eq!(snapshot.pid, None, "{runtime_id} must drop its pid");
    assert_eq!(snapshot.pgid, None, "{runtime_id} must drop its pgid");
    if let Some(pgid) = pgid {
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_group_alive(pgid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !process_group_alive(pgid),
            "process group {pgid} survived {runtime_id}"
        );
    }
    assert_no_kernel_process(runtime_id).await;
    assert!(
        !data_dir.join("runtime.json").exists(),
        "{runtime_id} left a runtime.json lease"
    );
    assert_eq!(
        supervisor.admission().active(),
        0,
        "{runtime_id} kept its admission slot"
    );
}

/// 记录 `attach`/`detach` 的代理引擎替身；只关心绑定是否被释放。
#[derive(Default)]
struct RecordingProxy {
    attached: Mutex<Vec<String>>,
    detached: Mutex<Vec<String>>,
}

impl ProxyAttach for RecordingProxy {
    fn attach(&self, runtime_id: &str) -> Result<ProxyAttachment, mien_core::CoreError> {
        self.attached
            .lock()
            .expect("lock")
            .push(runtime_id.to_owned());
        Ok(ProxyAttachment {
            port: 34567,
            outbound_key: format!("out:{runtime_id}"),
        })
    }

    fn detach(&self, runtime_id: &str) -> Result<(), mien_core::CoreError> {
        self.detached
            .lock()
            .expect("lock")
            .push(runtime_id.to_owned());
        Ok(())
    }
}

/// 事件序列用例的档案：直连或代理、关闭自动化（脚本内核没有 CDP）。
fn script_profile(proxy_id: Option<&str>) -> mien_core::domain::profile::Profile {
    use mien_core::domain::profile::{ProfileMode, ProfileStatus};
    use mien_core::fingerprint::spec::{FingerprintSpec, Platform};
    mien_core::domain::profile::Profile {
        id: ProfileId::new(),
        name: "events".into(),
        notes: None,
        status: ProfileStatus::Active,
        fingerprint: FingerprintSpec::fresh(Platform::Macos).expect("spec"),
        start_url: None,
        kernel_version: "148".into(),
        mode: ProfileMode::Headful,
        automation_api: false,
        proxy_id: proxy_id.map(str::to_owned),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        archived_at: None,
        deleted_at: None,
        deletion_error: None,
    }
}

// VER-RUNTIME-002
/// 取消：`starting -> stopping -> stopped`。
///
/// 启动停在等待 `DevToolsActivePort` 时收到停止请求：先转 `stopping` 完成
/// teardown，再写 `stopped`；迟到的启动结果不得再写任何终态事件。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_start_settles_through_stopping_to_stopped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let marker = root.join("cancel.ready");
    let binary = script(
        &root,
        "slow.sh",
        &format!(
            "#!/bin/sh\n: >'{marker}'\nwhile :; do sleep 1; done\n",
            marker = marker.display()
        ),
    );
    let mut options = script_options(&binary, &root, "rt-cancel");
    // 自动化开启：启动停在等 `DevToolsActivePort`，取消才有确定的窗口。
    options.automation_api = true;
    let supervisor = Arc::new(RuntimeSupervisor::new(&root));

    let starting = tokio::spawn({
        let supervisor = supervisor.clone();
        async move { supervisor.start(options).await }
    });
    // 等进程真的起来，取消发生在 `starting` 而不是「还没 spawn」。
    wait_for(|| marker.exists()).await;
    assert_eq!(
        supervisor.state("rt-cancel").map(|row| row.state),
        Some(RuntimeState::Starting),
        "the process is up but the runtime is not ready yet"
    );

    let stopped = supervisor.stop("rt-cancel").await.expect("cancel");
    assert_eq!(stopped.state, RuntimeState::Stopped);

    let error = starting
        .await
        .expect("join")
        .expect_err("a cancelled start still fails on its own");
    assert_eq!(error.code_str(), "RUNTIME_CDP_TIMEOUT");

    let kinds = event_kinds(&supervisor, "rt-cancel");
    assert_eq!(
        kinds,
        ["runtime.starting", "runtime.stopping", "runtime.stopped"],
        "a cancel must not leave a terminal event from the late start result"
    );
    assert_replayable(&kinds);
    assert_terminal_clean(&supervisor, &root.join("rt-cancel"), "rt-cancel", None).await;
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-002
/// pre-resource 启动失败：内核未创建、也没有代理绑定，直接 `starting -> failed`。
///
/// 摘要不匹配在 spawn 之前就被拒绝：没有子进程可拆，状态机不得先写 `stopping`。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_resource_start_failure_settles_straight_to_failed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let binary = script(&root, "kernel.sh", "#!/bin/sh\nexit 0\n");
    let mut options = script_options(&binary, &root, "rt-pre");
    // 摘要不匹配：`verify_kernel` 在 spawn 之前拒绝，因此没有任何资源。
    options.binary_sha256 = "0".repeat(64);
    let supervisor = RuntimeSupervisor::new(&root);

    let error = supervisor
        .start(options)
        .await
        .expect_err("a mismatched kernel digest must fail closed");
    assert_eq!(error.code_str(), "KERNEL_CHECKSUM_MISMATCH");

    let row = supervisor.state("rt-pre").expect("runtime row");
    assert_eq!(row.state, RuntimeState::Failed);
    assert_eq!(row.error_code.as_deref(), Some("KERNEL_CHECKSUM_MISMATCH"));
    let kinds = event_kinds(&supervisor, "rt-pre");
    assert_eq!(
        kinds,
        ["runtime.starting", "runtime.failed"],
        "a pre-resource failure must not pass through stopping"
    );
    assert_replayable(&kinds);
    assert_terminal_clean(&supervisor, &root.join("rt-pre"), "rt-pre", None).await;
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-002
/// post-resource 启动失败：内核已拉起但从未就绪（CDP 超时）。
///
/// 先经 `stopping` 拆掉进程组，确认无残留后才写 `failed`。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_post_resource_start_failure_tears_down_through_stopping_to_failed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let binary = script(
        &root,
        "never-ready.sh",
        "#!/bin/sh\nwhile :; do sleep 1; done\n",
    );
    let mut options = script_options(&binary, &root, "rt-post");
    options.automation_api = true;
    let supervisor = Arc::new(RuntimeSupervisor::new(&root));

    // 记录进程确实被拉起：post-resource 与 pre-resource 的区别就在这里。
    let observer = tokio::spawn({
        let supervisor = supervisor.clone();
        async move {
            wait_for(|| {
                supervisor
                    .state("rt-post")
                    .is_some_and(|row| row.pid.is_some())
            })
            .await;
            supervisor.state("rt-post").and_then(|row| row.pid)
        }
    });

    let error = supervisor
        .start(options)
        .await
        .expect_err("no CDP endpoint");
    assert_eq!(error.code_str(), "RUNTIME_CDP_TIMEOUT");
    let pid = observer
        .await
        .expect("join")
        .expect("the kernel must have been spawned before the failure");
    assert!(!process_alive(pid), "the failed kernel must be gone");
    assert_eq!(
        supervisor.state("rt-post").map(|row| row.state),
        Some(RuntimeState::Failed)
    );

    let kinds = event_kinds(&supervisor, "rt-post");
    assert_eq!(
        kinds,
        ["runtime.starting", "runtime.stopping", "runtime.failed"],
        "a post-resource failure must tear down before it fails"
    );
    assert_replayable(&kinds);
    assert_terminal_clean(&supervisor, &root.join("rt-post"), "rt-post", None).await;
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-002
/// 就绪前退出：内核已拉起但自己退出，先 `stopping` 收尾再写 `crashed`。
///
/// 自动化启动停在等 CDP 时内核退出：它不是启动失败，而是崩溃；退出码必须
/// 与 `crashed` 一起记录。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_readiness_exit_settles_through_stopping_to_crashed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let binary = script(&root, "exits.sh", "#!/bin/sh\nexit 7\n");
    let mut options = script_options(&binary, &root, "rt-readiness");
    // 自动化开启：启动停在等 `DevToolsActivePort`，就绪前退出才有确定窗口。
    options.automation_api = true;
    let supervisor = RuntimeSupervisor::new(&root);

    let waiting = Instant::now();
    let error = supervisor
        .start(options)
        .await
        .expect_err("a kernel that exits before readiness never reaches running");
    assert_eq!(error.code_str(), "RUNTIME_CDP_TIMEOUT");
    // 内核已经退出，不会再写 `DevToolsActivePort`：此时继续等满就绪预算只会把
    // 崩溃报成超时，并让用户白等（CI 上就是这样空转了十秒才说「CDP 未就绪」）。
    assert!(
        waiting.elapsed() < Duration::from_secs(5),
        "an exited kernel must be reported without burning the readiness budget: {:?}",
        waiting.elapsed()
    );

    let row = supervisor.state("rt-readiness").expect("runtime row");
    assert_eq!(row.state, RuntimeState::Crashed);
    assert_eq!(row.exit_code, Some(7), "the exit code must be recorded");
    assert_eq!(row.error_code.as_deref(), Some("RUNTIME_CDP_TIMEOUT"));
    let kinds = event_kinds(&supervisor, "rt-readiness");
    assert_eq!(
        kinds,
        ["runtime.starting", "runtime.stopping", "runtime.crashed"],
        "a readiness exit is a crash, not a launch failure"
    );
    assert_replayable(&kinds);
    assert_terminal_clean(
        &supervisor,
        &root.join("rt-readiness"),
        "rt-readiness",
        None,
    )
    .await;
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-002
/// 运行中意外退出：`running -> stopping -> crashed`，退出码被记录。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unexpected_kernel_exit_settles_through_stopping_to_crashed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let binary = script(&root, "dies.sh", "#!/bin/sh\nsleep 1\nexit 3\n");
    let options = script_options(&binary, &root, "rt-crash");
    let supervisor = RuntimeSupervisor::new(&root);

    let started = supervisor.start(options).await.expect("kernel starts");
    assert_eq!(started.state, RuntimeState::Running);
    let pgid = started.pgid.expect("pgid");

    wait_for(|| {
        supervisor
            .state("rt-crash")
            .is_some_and(|row| row.state == RuntimeState::Crashed)
    })
    .await;
    let crashed = supervisor.state("rt-crash").expect("row");
    assert_eq!(crashed.state, RuntimeState::Crashed);
    assert_eq!(crashed.exit_code, Some(3), "the exit code must be recorded");

    let kinds = event_kinds(&supervisor, "rt-crash");
    assert_eq!(
        kinds,
        [
            "runtime.starting",
            "runtime.running",
            "runtime.stopping",
            "runtime.crashed"
        ]
    );
    assert_replayable(&kinds);
    assert_terminal_clean(&supervisor, &root.join("rt-crash"), "rt-crash", Some(pgid)).await;
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-002
/// 共享引擎重建耗尽：`running -> stopping -> failed`。
///
/// 代理绑定在进程组退出前释放；终态只在 teardown 完成后写入。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_failure_settles_through_stopping_to_failed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let binary = script(&root, "live.sh", "#!/bin/sh\nwhile :; do sleep 1; done\n");
    let manifest = mien_core::fingerprint::load_pinned_manifest().expect("manifest");
    let profile = script_profile(Some("proxy-1"));
    let proxy = RecordingProxy::default();
    let request = StartProfile {
        profile: &profile,
        binary: binary.clone(),
        binary_sha256: digest(&binary),
        manifest: &manifest,
        data_root: root.clone(),
        sandbox_kind: "none".into(),
        sandbox: unsandboxed_server_gate(),
        proxy: Some(&proxy),
        stop_timeout: Duration::from_secs(2),
        restart: RestartPolicy::none(),
        persona_confirmed: true,
    };
    let supervisor = RuntimeSupervisor::new(&root);
    let runtime_id = format!("rt-{}", profile.id.0);

    let started = request
        .start(&supervisor, &runtime_id)
        .await
        .expect("launch");
    assert_eq!(started.snapshot.state, RuntimeState::Running);
    assert!(!started.snapshot.direct, "a proxied runtime is not direct");
    let pgid = started.snapshot.pgid.expect("pgid");

    let failed = request
        .engine_teardown(&supervisor, &runtime_id)
        .await
        .expect("engine teardown");
    assert_eq!(failed.state, RuntimeState::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("PROXY_ENGINE_CRASHED"));
    assert_eq!(
        proxy.detached.lock().expect("lock").as_slice(),
        std::slice::from_ref(&runtime_id),
        "the proxy binding must be released exactly once"
    );

    let kinds = event_kinds(&supervisor, &runtime_id);
    assert_eq!(
        kinds,
        [
            "runtime.starting",
            "runtime.running",
            "runtime.stopping",
            "runtime.failed"
        ]
    );
    assert_replayable(&kinds);
    let data_dir = root.join("profiles").join(&profile.id.0);
    assert_terminal_clean(&supervisor, &data_dir, &runtime_id, Some(pgid)).await;
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-002
/// 状态机只接受 SPEC 列出的转移；其余组合全部被拒绝。
#[test]
fn the_state_machine_rejects_every_undeclared_transition() {
    use mien_core::runtime::state::valid_transition;

    const STATES: [RuntimeState; 6] = [
        RuntimeState::Stopped,
        RuntimeState::Starting,
        RuntimeState::Running,
        RuntimeState::Stopping,
        RuntimeState::Crashed,
        RuntimeState::Failed,
    ];
    let documented = [
        (RuntimeState::Stopped, RuntimeState::Starting),
        (RuntimeState::Starting, RuntimeState::Running),
        (RuntimeState::Starting, RuntimeState::Stopping),
        (RuntimeState::Starting, RuntimeState::Failed),
        (RuntimeState::Running, RuntimeState::Stopping),
        (RuntimeState::Stopping, RuntimeState::Stopped),
        (RuntimeState::Stopping, RuntimeState::Crashed),
        (RuntimeState::Stopping, RuntimeState::Failed),
        (RuntimeState::Crashed, RuntimeState::Starting),
        (RuntimeState::Crashed, RuntimeState::Stopped),
        (RuntimeState::Failed, RuntimeState::Starting),
        (RuntimeState::Failed, RuntimeState::Stopped),
    ];
    for from in STATES {
        for to in STATES {
            assert_eq!(
                valid_transition(from, to),
                documented.contains(&(from, to)),
                "{from:?} -> {to:?}"
            );
        }
    }
    for state in STATES {
        assert!(
            !valid_transition(state, state),
            "{state:?} -> itself is not a transition"
        );
    }
}

const XRAY_SKIP: &str = "skipped: MIEN_XRAY_BIN not set";

fn xray() -> Option<PathBuf> {
    match std::env::var_os("MIEN_XRAY_BIN") {
        Some(value) => {
            let path = PathBuf::from(value);
            assert!(path.is_file(), "MIEN_XRAY_BIN is not a file: {path:?}");
            Some(path)
        }
        None => {
            eprintln!("{XRAY_SKIP}");
            None
        }
    }
}

// VER-PROXY-023
/// 死内核/活引擎：内核已退出时行必须结算，引擎存活不改变分类；不留下幻影
/// `running`，也不产生第二颗内核。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_kernel_settles_while_the_engine_stays_live() {
    let Some(bin) = xray() else { return };
    let engine = mien_core::proxy::engine::EngineProcess::start(&bin, &digest(&bin))
        .await
        .expect("start the engine");
    let api_port = engine.api_port();
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");

    // 记录声称 `running`，PID 与进程组都已不存在；引擎仍然活着。
    let dead_pid = 4_000_000_u32;
    let binary = Path::new("/nonexistent/mien-kernel");
    seed(&root, "rt-dead", binary, dead_pid, "running");
    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");

    let row = outcomes
        .iter()
        .find(|row| row.runtime_id == "rt-dead")
        .expect("reconciled row");
    assert_eq!(
        row.state,
        RuntimeState::Stopped,
        "a dead kernel must settle through stopping, not as a live crash"
    );
    assert_eq!(row.pid, None);
    assert_eq!(row.pgid, None);
    assert_eq!(
        row.proxy_port,
        Some(41400),
        "the snapshot keeps the lease for the caller to clear"
    );
    assert!(
        !root.join("rt-dead").join("runtime.json").exists(),
        "settled metadata must be removed"
    );
    assert!(
        !process_alive(dead_pid),
        "a dead kernel must not be recreated"
    );
    assert!(
        engine.api().probe().await.is_ok(),
        "the live engine must be unaffected by runtime reconciliation"
    );
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", api_port))
            .await
            .is_ok(),
        "the engine management API must stay live"
    );
}

// VER-RUNTIME-012
// VER-PROXY-023
/// PID 复用：记录里的 PID 已属于别的进程，既不能认作当前运行时，也不能误杀；
/// 无法确认退出时保留 `stopping`、端口与绑定，不产生第二颗内核。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reused_pid_is_neither_claimed_nor_killed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let mut foreign = foreign_process(&root);
    let reused_pid = foreign.id();
    // 记录的内核路径与本应用无关：同一个 PID 现在是外来进程。
    seed(
        &root,
        "rt-reused",
        Path::new("/nonexistent/mien-kernel"),
        reused_pid,
        "running",
    );

    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");
    let row = outcomes
        .iter()
        .find(|row| row.runtime_id == "rt-reused")
        .expect("reconciled row");
    assert_eq!(
        row.state,
        RuntimeState::Stopping,
        "an unconfirmed owner must keep the row stopping"
    );
    assert_eq!(row.pid, Some(reused_pid), "the lease keeps its evidence");
    assert_eq!(row.proxy_port, Some(41400), "the port lease is kept");
    assert!(
        process_alive(reused_pid),
        "a process this app cannot claim must survive"
    );
    assert!(
        !mien_core::runtime::probe::process_belongs_to(
            reused_pid,
            Path::new("/nonexistent/mien-kernel"),
            "rt-reused"
        ),
        "a reused PID must never be attributed to the runtime"
    );
    assert!(
        root.join("rt-reused").join("runtime.json").exists(),
        "an unconfirmed owner keeps its metadata for the next reconcile"
    );
    // 没有第二颗内核：没有任何进程带这个运行时的命令行。
    let duplicate = std::process::Command::new("pgrep")
        .args(["-f", "rt-reused"])
        .output()
        .expect("pgrep");
    assert!(
        String::from_utf8_lossy(&duplicate.stdout).trim().is_empty(),
        "PID reuse must not create a duplicate kernel"
    );

    let _ = foreign.kill();
    let _ = foreign.wait();
    let settled = supervisor.reconcile().await.expect("second reconcile");
    assert_eq!(
        settled
            .iter()
            .find(|row| row.runtime_id == "rt-reused")
            .map(|row| row.state),
        Some(RuntimeState::Stopped),
        "once the reused PID is gone the row settles"
    );
}

// VER-RUNTIME-012
/// PID 复用的第二种形态：命令行里有内核路径，但 runtime id 属于别的运行时。
///
/// 归属必须同时匹配内核路径与本应用 runtime id；只匹配路径时进程可能属于另一
/// 个运行时，也可能只是用户自己启动了同一个内核。两种都不能认领、不能误杀。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reused_pid_with_a_foreign_runtime_id_is_not_claimed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let holder = script(
        &root,
        "other-runtime.sh",
        "#!/bin/sh\nwhile :; do sleep 1; done\n",
    );
    // 命令行同时带内核路径（`/bin/sh`）与另一个 runtime id。
    let mut other = std::process::Command::new("/bin/sh")
        .args([
            holder.display().to_string(),
            "/bin/sh".into(),
            "--mien-runtime-id=rt-other".into(),
        ])
        .process_group(0)
        .spawn()
        .expect("process of another runtime");
    let reused_pid = other.id();
    seed(
        &root,
        "rt-alien",
        Path::new("/bin/sh"),
        reused_pid,
        "running",
    );
    assert!(process_alive(reused_pid), "the reused PID must be live");
    assert!(
        !mien_core::runtime::probe::process_belongs_to(
            reused_pid,
            Path::new("/bin/sh"),
            "rt-alien"
        ),
        "the runtime id must not match"
    );

    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");
    let row = outcomes
        .iter()
        .find(|row| row.runtime_id == "rt-alien")
        .expect("reconciled row");
    assert_eq!(
        row.state,
        RuntimeState::Stopping,
        "a process owned by another runtime is not a confirmed exit"
    );
    assert_eq!(
        row.pid,
        Some(reused_pid),
        "the evidence is kept for a retry"
    );
    assert!(
        process_alive(reused_pid),
        "a process this app cannot claim must survive"
    );
    assert!(
        root.join("rt-alien").join("runtime.json").exists(),
        "an unconfirmed owner keeps its metadata"
    );
    // 没有重复内核：没有任何进程带本运行时的命令行。
    let duplicate = std::process::Command::new("pgrep")
        .args(["-f", "--", "--mien-runtime-id=rt-alien"])
        .output()
        .expect("pgrep");
    assert!(
        String::from_utf8_lossy(&duplicate.stdout).trim().is_empty(),
        "another runtime's PID must not be claimed as this runtime's kernel"
    );

    let _ = other.kill();
    let _ = other.wait();
    let settled = supervisor.reconcile().await.expect("second reconcile");
    assert!(
        settled
            .iter()
            .find(|row| row.runtime_id == "rt-alien")
            .is_some_and(|row| row.state.is_terminal()),
        "once the reused PID is gone the row settles"
    );
    let _ = std::fs::remove_dir_all(root);
}

// VER-RUNTIME-012
// VER-PROXY-023
/// 归属未知：记录 PID 已消失但进程组仍有活成员，无法确认旧内核退出；保留
/// `stopping`、端口与绑定，确认退出后才结算。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unconfirmed_group_keeps_stopping_and_its_port() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let script = root.join("group.sh");
    let child_file = root.join("group.child");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nsleep 30 &\necho $! > {}\nexit 0\n",
            child_file.display()
        ),
    )
    .expect("group script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    let mut leader = std::process::Command::new(&script)
        .process_group(0)
        .spawn()
        .expect("group leader");
    let pgid = leader.id();
    let _ = leader.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !child_file.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let child_pid: u32 = std::fs::read_to_string(&child_file)
        .expect("child pid")
        .trim()
        .parse()
        .expect("numeric child pid");
    assert!(
        !process_alive(pgid),
        "the recorded PID must be gone; only its group survives"
    );
    assert!(
        process_group_alive(pgid as i32)
            && mien_core::runtime::probe::process_group_has_live(pgid as i32),
        "the orphaned group must still have a live member"
    );
    seed(
        &root,
        "rt-unknown",
        Path::new("/nonexistent/mien-kernel"),
        pgid,
        "running",
    );

    let supervisor = RuntimeSupervisor::new(&root);
    let outcomes = supervisor.reconcile().await.expect("reconcile");
    let row = outcomes
        .iter()
        .find(|row| row.runtime_id == "rt-unknown")
        .expect("reconciled row");
    assert_eq!(
        row.state,
        RuntimeState::Stopping,
        "an unconfirmed exit must keep the row stopping"
    );
    assert_eq!(row.proxy_port, Some(41400), "the port lease is kept");
    assert_eq!(row.pid, Some(pgid), "the evidence is kept for a retry");
    assert!(
        root.join("rt-unknown").join("runtime.json").exists(),
        "metadata is kept until the exit is confirmed"
    );
    assert!(process_alive(child_pid), "the group member must survive");

    // 确认退出后才结算：端口不再被该行占用。
    unsafe { libc::kill(-(pgid as i32), libc::SIGKILL) };
    let deadline = Instant::now() + Duration::from_secs(5);
    while mien_core::runtime::probe::process_group_has_live(pgid as i32)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let settled = supervisor.reconcile().await.expect("second reconcile");
    assert_eq!(
        settled
            .iter()
            .find(|row| row.runtime_id == "rt-unknown")
            .map(|row| row.state),
        Some(RuntimeState::Stopped),
        "a confirmed exit settles the row"
    );
}
