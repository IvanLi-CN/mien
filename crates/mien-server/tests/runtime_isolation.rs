//! `VER-RUNTIME-018`：只有进入 `running` 的事务改写 `last_known_isolation`。
//!
//! 四条路径都走生产启动用例 `profiles::start` 与真实数据库：
//!
//! - 成功启动在写 `running` 的同一事务把本次 `isolation` 复制为历史结论；
//!   停止不改写它，从未启动时档案仍是 RT=`stopped`、IS=`unknown`；
//! - 沙箱探针通过但 spawn 失败（内核文件不可执行）只写 `failed`/`unknown`，
//!   上一次成功结论原样保留；
//! - 沙箱探针通过但 CDP 就绪超时（脚本内核不写 `DevToolsActivePort`）同样只写
//!   `failed`/`unknown`；`starting` 期间行仍保持上一次的结论；
//! - pre-resource 失败（跨系统画像被拒绝）同样不改写历史结论。
//!
//! 脚本内核不需要真实 Chromium。Linux 上只有宿主无法确认命名空间沙箱时脚本
//! 才能以显式 `unsandboxed` 启动；宿主能确认时正向用例显式跳过（脚本无法伪装
//! 沙箱），失败路径不受影响。CI 的 `rust` job 不启用 seccomp，正向用例实际执行。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mien_core::domain::profile::{CreateProfile, ProfileMode};
use mien_core::fingerprint::spec::{FingerprintSpec, Platform};
use mien_core::runtime::{Isolation, RuntimeState};
use mien_core::storage::sqlite::SqliteProfileRepository;
use mien_server::profiles;
use mien_server::state::AppState;
use sqlx::SqlitePool;
use tempfile::TempDir;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

/// 测试用服务端门禁：显式 `ALLOW_UNSANDBOXED=1` 且包含性探针通过。
///
/// 脚本内核无法沙箱（真实部署里只有显式无沙箱开关加包含性探针才会启动）；
/// 这些用例测的是启动事务与历史结论，不是沙箱本身。
fn passing_containment() -> Arc<dyn mien_core::runtime::ContainmentProbe> {
    fn pass(_: &str) -> Result<(), mien_core::CoreError> {
        Ok(())
    }
    Arc::new(pass)
}

/// 已迁移的数据根；每个用例独享库与目录。
fn data_root() -> (TempDir, PathBuf, SqlitePool) {
    let directory = TempDir::new().expect("temp dir");
    let root = directory.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let pool = mien_core::storage::open_and_migrate(&root.join("mien.db")).expect("migrate");
    (directory, root, pool)
}

/// 循环睡住的脚本内核；不会写 `DevToolsActivePort`。
fn script(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

/// 服务状态：直连出口、无沙箱门禁与显式内核都由用例打开。
fn app(root: &Path, pool: &SqlitePool, kernel: &Path) -> AppState {
    AppState::new(root, Some(pool.clone()))
        .with_allow_direct_egress(true)
        .with_allow_unsandboxed(true)
        .with_containment(Some(passing_containment()))
        .with_kernel_bin(Some(kernel.to_path_buf()))
}

fn profile(
    rt: &tokio::runtime::Runtime,
    pool: &SqlitePool,
    root: &Path,
    name: &str,
    automation_api: bool,
    fingerprint: FingerprintSpec,
) -> String {
    let repository = SqliteProfileRepository::new(pool.clone(), root).expect("repository");
    rt.block_on(
        repository.create(CreateProfile {
            name: name.into(),
            fingerprint,
            start_url: None,
            proxy_id: None,
            notes: None,
            kernel_version: mien_core::fingerprint::load_pinned_manifest()
                .expect("pinned manifest")
                .kernel_version,
            mode: ProfileMode::Headless,
            automation_api,
        }),
    )
    .expect("create profile")
    .id
    .0
}

/// 模拟一次更早的成功运行：行已经是终态，历史结论是 `verdict`。
fn seed_prior_verdict(
    rt: &tokio::runtime::Runtime,
    pool: &SqlitePool,
    profile_id: &str,
    verdict: &str,
) {
    rt.block_on(async {
        sqlx::query(
            "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,updated_at) \
             VALUES (?1,?2,'stopped','headless',?3,?3,'2026-01-01T00:00:00.000Z')",
        )
        .bind(format!("rt-{profile_id}"))
        .bind(profile_id)
        .bind(verdict)
        .execute(pool)
        .await
        .expect("seed runtime row");
    });
}

/// `(state, isolation, last_known_isolation, pid, pgid)`。
type Row = (String, String, String, Option<i64>, Option<i64>);

fn row(rt: &tokio::runtime::Runtime, pool: &SqlitePool, profile_id: &str) -> Row {
    rt.block_on(async {
        sqlx::query_as(
            "SELECT state,isolation,last_known_isolation,pid,pgid FROM runtimes WHERE profile_id=?1",
        )
        .bind(profile_id)
        .fetch_one(pool)
        .await
    })
    .expect("runtime row")
}

fn isolation_str(isolation: Isolation) -> &'static str {
    match isolation {
        Isolation::Enforced => "enforced",
        Isolation::Unsandboxed => "unsandboxed",
        Isolation::Unknown => "unknown",
    }
}

fn assert_failed_without_overwriting(
    rt: &tokio::runtime::Runtime,
    pool: &SqlitePool,
    id: &str,
    verdict: &str,
) {
    let (state, isolation, last_known, pid, pgid) = row(rt, pool, id);
    assert_eq!(state, "failed", "a refused launch is terminal");
    assert_eq!(
        isolation, "unknown",
        "a failed attempt must not claim a run verdict"
    );
    assert_eq!(
        last_known, verdict,
        "a failed attempt must not overwrite the last successful running verdict"
    );
    assert_eq!(
        (pid, pgid),
        (None, None),
        "a failed attempt owns no process"
    );
}

// VER-RUNTIME-018
/// 进入 `running` 的同一事务复制本次结论；停止不改写；从未启动是 stopped/unknown。
#[test]
fn a_running_start_is_the_only_transaction_that_writes_the_last_known_verdict() {
    // 宿主能确认命名空间沙箱时，脚本内核会在 spawn 后被发现没有沙箱而拒绝启动；
    // 这条用例的正向分支只在无法确认的宿主上执行（CI runner 不启用 seccomp）。
    #[cfg(target_os = "linux")]
    if mien_core::runtime::probe::probe_linux_sandbox_host().is_ok() {
        eprintln!(
            "skipped: this host confirms the namespace sandbox, so a script kernel cannot prove it"
        );
        return;
    }

    let rt = runtime();
    let (_directory, root, pool) = data_root();
    let kernel = script(&root, "loop.sh");
    let id = profile(
        &rt,
        &pool,
        &root,
        "isolation-running",
        false,
        FingerprintSpec::host_aligned().expect("host-aligned fingerprint"),
    );
    let app = app(&root, &pool, &kernel);

    let never = rt
        .block_on(profiles::runtime(&app, &id))
        .expect("runtime view");
    assert_eq!(never.state, RuntimeState::Stopped);
    assert_eq!(
        never.isolation,
        Isolation::Unknown,
        "a profile that never ran has no historical verdict"
    );

    let started = rt.block_on(profiles::start(&app, &id)).expect("start");
    assert_eq!(started.state, RuntimeState::Running);
    assert_ne!(
        started.isolation,
        Isolation::Unknown,
        "a successful start always has a verdict"
    );
    let (state, isolation, last_known, pid, _pgid) = row(&rt, &pool, &id);
    assert_eq!(state, "running");
    assert_eq!(
        isolation,
        isolation_str(started.isolation),
        "the runtime row keeps this run's verdict"
    );
    assert_eq!(
        last_known, isolation,
        "the transaction that enters running copies this run's verdict"
    );
    assert_ne!(last_known, "unknown");
    assert!(pid.is_some(), "a running row owns its kernel");

    // Profile/proof 读历史结论，Runtime 读本次结论；成功启动后两者一致。
    let detail = rt.block_on(profiles::get(&app, &id)).expect("profile view");
    assert_eq!(detail.isolation, started.isolation);
    assert_eq!(
        detail.runtime.expect("runtime view").isolation,
        started.isolation
    );

    let stopped = rt
        .block_on(profiles::stop(&app, &id, "req-isolation-stop"))
        .expect("stop");
    assert_eq!(stopped.state, RuntimeState::Stopped);
    let (state, isolation_after, last_known_after, pid_after, _) = row(&rt, &pool, &id);
    assert_eq!(state, "stopped");
    assert_eq!(
        last_known_after, last_known,
        "a stop must not overwrite the last successful verdict"
    );
    assert_eq!(
        isolation_after, isolation,
        "the observed run verdict stays readable after the stop"
    );
    assert_eq!(pid_after, None, "a stopped row owns no process");
}

// VER-RUNTIME-018
/// 探针通过、spawn 失败：只写 failed/unknown，上一次成功结论原样保留。
#[cfg(unix)]
#[test]
fn a_spawn_failure_after_the_sandbox_probe_keeps_the_previous_verdict() {
    let rt = runtime();
    let (_directory, root, pool) = data_root();
    let kernel = root.join("not-executable.sh");
    std::fs::write(&kernel, "#!/bin/sh\nexit 0\n").expect("kernel placeholder");
    // 故意不 chmod +x：摘要校验通过，spawn 失败。
    let id = profile(
        &rt,
        &pool,
        &root,
        "isolation-spawn",
        false,
        FingerprintSpec::host_aligned().expect("host-aligned fingerprint"),
    );
    seed_prior_verdict(&rt, &pool, &id, "enforced");
    let app = app(&root, &pool, &kernel);

    let error = rt
        .block_on(profiles::start(&app, &id))
        .expect_err("a non-executable kernel must fail closed");
    assert_eq!(
        error.code.as_str(),
        "RUNTIME_SPAWN_FAILED",
        "the sandbox probe must have succeeded before the spawn failed"
    );
    assert_failed_without_overwriting(&rt, &pool, &id, "enforced");
    assert!(
        !root
            .join("profiles")
            .join(&id)
            .join("runtime.json")
            .exists(),
        "a failed spawn must not leave a runtime lease"
    );
}

// VER-RUNTIME-018
/// 探针通过、CDP 就绪超时：`starting` 期间行不动，失败后只写 failed/unknown。
#[test]
fn a_cdp_timeout_after_the_sandbox_probe_keeps_the_previous_verdict() {
    let rt = runtime();
    let (_directory, root, pool) = data_root();
    let kernel = script(&root, "no-cdp.sh");
    let id = profile(
        &rt,
        &pool,
        &root,
        "isolation-cdp",
        true,
        FingerprintSpec::host_aligned().expect("host-aligned fingerprint"),
    );
    seed_prior_verdict(&rt, &pool, &id, "unsandboxed");
    let app = app(&root, &pool, &kernel);
    let runtime_id = format!("rt-{id}");

    let start = {
        let app = app.clone();
        let id = id.clone();
        rt.spawn(async move { profiles::start(&app, &id).await })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let state = app.supervisor().state(&runtime_id).map(|row| row.state);
        if state == Some(RuntimeState::Starting) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the start never reached `starting`: {state:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let (state, isolation, last_known, _, _) = row(&rt, &pool, &id);
    assert_eq!(
        state, "stopped",
        "writing `starting` must not touch the persisted verdict"
    );
    assert_eq!(isolation, "unsandboxed");
    assert_eq!(last_known, "unsandboxed");

    let error = rt
        .block_on(start)
        .expect("start task")
        .expect_err("a kernel without DevToolsActivePort must time out");
    assert_eq!(
        error.code.as_str(),
        "RUNTIME_CDP_TIMEOUT",
        "the sandbox probe must have succeeded before the CDP wait"
    );
    assert_failed_without_overwriting(&rt, &pool, &id, "unsandboxed");
}

// VER-RUNTIME-018
/// pre-resource 失败（跨系统画像未确认）同样只写 failed/unknown。
#[test]
fn a_pre_resource_refusal_keeps_the_previous_verdict() {
    let rt = runtime();
    let (_directory, root, pool) = data_root();
    let kernel = root.join("never-spawned");
    std::fs::write(&kernel, b"#!/bin/sh\n").expect("kernel placeholder");
    let platform = if cfg!(target_os = "macos") {
        Platform::Linux
    } else if cfg!(target_os = "linux") {
        Platform::Windows
    } else {
        Platform::Macos
    };
    let id = profile(
        &rt,
        &pool,
        &root,
        "isolation-pre-resource",
        false,
        FingerprintSpec::fresh(platform).expect("cross-system fingerprint"),
    );
    seed_prior_verdict(&rt, &pool, &id, "enforced");
    let app = app(&root, &pool, &kernel);

    let error = rt
        .block_on(profiles::start(&app, &id))
        .expect_err("a cross-system persona needs explicit confirmation");
    assert_eq!(
        error.code.as_str(),
        "FINGERPRINT_INVALID",
        "the refusal must happen before any process or proxy resource"
    );
    assert_failed_without_overwriting(&rt, &pool, &id, "enforced");
    assert!(
        !root
            .join("profiles")
            .join(&id)
            .join("runtime.json")
            .exists(),
        "a pre-resource refusal must not leave a runtime lease"
    );
}
