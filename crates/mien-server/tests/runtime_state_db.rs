//! `VER-RUNTIME-002`：控制面写回的 `runtimes` 行必须与最终状态一致。
//!
//! 假内核是 `/bin/sh` 循环脚本：成功启动与停止需要 macOS 的 seatbelt 门禁
//! （脚本无法沙箱，Linux 的命名空间探针会拒绝它），非 macOS 宿主打印显式跳过
//! 原因。启动失败路径不拉起内核，因此在所有宿主上都执行。
//!
//! `crashed` 由监督器的监视循环产生；运行时转移订阅者把它写回行并追加到
//! `event_log`，因此没有控制面重启也能从行与事件流重建同一结论。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mien_core::domain::profile::{CreateProfile, ProfileMode};
use mien_core::fingerprint::spec::FingerprintSpec;
use mien_core::runtime::RuntimeState;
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

fn passing_containment() -> Arc<dyn mien_core::runtime::ContainmentProbe> {
    fn pass(_: &str) -> Result<(), mien_core::CoreError> {
        Ok(())
    }
    Arc::new(pass)
}

/// 循环睡住的脚本内核；服务端启动不需要真实 Chromium。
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

/// 已迁移的数据根与服务状态；直连出口与无沙箱门禁都由用例显式打开。
fn state(root: &Path, pool: SqlitePool, kernel: Option<PathBuf>) -> AppState {
    AppState::new(root, Some(pool))
        .with_allow_direct_egress(true)
        .with_allow_unsandboxed(true)
        .with_containment(Some(passing_containment()))
        .with_kernel_bin(kernel)
}

fn db_state(pool: &SqlitePool, profile_id: &str) -> String {
    runtime()
        .block_on(async {
            sqlx::query_scalar("SELECT state FROM runtimes WHERE profile_id=?1")
                .bind(profile_id)
                .fetch_one(pool)
                .await
        })
        .expect("runtime row")
}

/// 某档案的运行时事件，按 `event_log.sequence` 排序。
fn runtime_events(pool: &SqlitePool, profile_id: &str) -> Vec<(String, serde_json::Value)> {
    runtime().block_on(async {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT type, payload_json FROM event_log ORDER BY sequence")
                .fetch_all(pool)
                .await
                .expect("event rows");
        rows.into_iter()
            .filter(|(kind, _)| kind.starts_with("runtime."))
            .filter_map(|(kind, payload)| {
                let payload: serde_json::Value =
                    serde_json::from_str(&payload).expect("payload json");
                (payload["profile_id"].as_str() == Some(profile_id)).then_some((kind, payload))
            })
            .collect()
    })
}

/// 控制面读到的最终状态（优先取进程内快照，否则回退到行）。
fn final_state(state: &AppState, profile_id: &str) -> RuntimeState {
    runtime()
        .block_on(profiles::runtime(state, profile_id))
        .expect("runtime view")
        .state
}

fn kernel_processes(runtime_id: &str) -> Vec<String> {
    let output = std::process::Command::new("pgrep")
        .args(["-fl", "--", &format!("--mien-runtime-id={runtime_id}")])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 已迁移的数据根、一个直连档案与它的内核脚本。
fn fixture(name: &str) -> (TempDir, PathBuf, SqlitePool, String, PathBuf) {
    fixture_with_automation(name, false)
}

/// [`fixture`] with an explicit `automation_api` preference.
fn fixture_with_automation(
    name: &str,
    automation_api: bool,
) -> (TempDir, PathBuf, SqlitePool, String, PathBuf) {
    let directory = TempDir::new().expect("temp dir");
    let root = directory.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");
    let pool = mien_core::storage::open_and_migrate(&root.join("mien.db")).expect("migrate");
    let kernel = script(&root, "kernel.sh");
    let manifest = mien_core::fingerprint::load_pinned_manifest().expect("manifest");
    let repository = SqliteProfileRepository::new(pool.clone(), &root).expect("repository");
    let profile = runtime()
        .block_on(repository.create(CreateProfile {
            name: name.into(),
            fingerprint: FingerprintSpec::host_aligned().expect("host-aligned spec"),
            start_url: None,
            proxy_id: None,
            notes: None,
            kernel_version: manifest.kernel_version,
            mode: ProfileMode::Headful,
            // 脚本内核没有 CDP：关闭自动化后启动以「进程存活 + 宽限」判定就绪。
            automation_api,
        }))
        .expect("create");
    (directory, root, pool, profile.id.0, kernel)
}

// VER-RUNTIME-002
/// 就绪前退出：内核已拉起但自己退出，控制面必须把行写成 `crashed`。
///
/// 这是 `starting -> stopping -> crashed` 的落库面：行与监督器快照一致，
/// 退出码被记录，终态行不保留 `pid`/`pgid`。
#[test]
fn a_readiness_exit_is_persisted_as_crashed() {
    if !cfg!(target_os = "macos") {
        eprintln!(
            "skipped: the seatbelt gate only confirms on macOS; a script kernel cannot sandbox on Linux"
        );
        return;
    }
    let (_directory, root, pool, profile_id, kernel) =
        fixture_with_automation("db-readiness-exit", true);
    // 自动化启动会等 `DevToolsActivePort`：让内核在就绪前自己退出。
    std::fs::write(&kernel, "#!/bin/sh\nexit 7\n").expect("write kernel");
    let app = state(&root, pool.clone(), Some(kernel));
    let rt = runtime();

    let error = rt
        .block_on(profiles::start(&app, &profile_id))
        .expect_err("a kernel that exits before readiness never reaches running");
    assert_eq!(error.code.as_str(), "RUNTIME_CDP_TIMEOUT");
    assert_eq!(db_state(&pool, &profile_id), "crashed");
    assert_eq!(final_state(&app, &profile_id), RuntimeState::Crashed);
    let (exit_code, pid, pgid): (Option<i64>, Option<i64>, Option<i64>) = rt
        .block_on(async {
            sqlx::query_as("SELECT exit_code,pid,pgid FROM runtimes WHERE profile_id=?1")
                .bind(&profile_id)
                .fetch_one(&pool)
                .await
        })
        .expect("runtime row");
    assert_eq!(exit_code, Some(7), "the exit code must reach the row");
    assert_eq!(pid, None);
    assert_eq!(pgid, None);
    assert!(
        kernel_processes(&format!("rt-{profile_id}")).is_empty(),
        "a crashed-before-ready runtime must not leave a kernel process"
    );
}

// VER-RUNTIME-002
/// 内核在监视循环运行期间退出：`running -> stopping -> crashed` 必须写回
/// `runtimes`（含退出码），并出现在外部观察者读取的事件流里，无需控制面重启。
#[test]
fn a_monitor_observed_crash_reaches_the_row_and_the_event_stream() {
    if !cfg!(target_os = "macos") {
        eprintln!(
            "skipped: the seatbelt gate only confirms on macOS; a script kernel cannot sandbox on Linux"
        );
        return;
    }
    let (_directory, root, pool, profile_id, _kernel) = fixture("db-crash");
    let dying = root.join("dies.sh");
    std::fs::write(&dying, "#!/bin/sh\nsleep 1\nexit 3\n").expect("write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dying, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let app = state(&root, pool.clone(), Some(dying));
    let rt = runtime();

    let started = rt
        .block_on(profiles::start(&app, &profile_id))
        .expect("start");
    assert_eq!(started.state, RuntimeState::Running);
    assert_eq!(db_state(&pool, &profile_id), "running");

    // 终态行不得保留代理绑定或仍计数的引用（REQ-RUNTIME-011 invariant）。
    // 订阅者用停止路径的同一个助手写回终态，所以这里预置一份绑定，验证
    // 监视循环产生的 `crashed` 也会递减并清空它们。
    rt.block_on(async {
        sqlx::query(
            "UPDATE runtimes SET proxy_port=34567, proxy_inbound_tag=?2, \
             proxy_outbound_key=?3, proxy_rule_tag=?4 WHERE profile_id=?1",
        )
        .bind(&profile_id)
        .bind(format!("rt:{profile_id}:in"))
        .bind("out:crash")
        .bind(format!("rt:{profile_id}:rule"))
        .execute(&pool)
        .await
        .expect("seed proxy bindings");
        sqlx::query(
            "INSERT INTO proxy_outbounds (outbound_key,route_key_json,ref_count,created_at,updated_at) \
             VALUES (?1,'{}',1,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .bind("out:crash")
        .execute(&pool)
        .await
        .expect("seed outbound reference");
    });

    // 监视循环发现内核以 3 退出；没有 stop 请求，也没有重启策略。
    let deadline = Instant::now() + Duration::from_secs(10);
    while db_state(&pool, &profile_id) != "crashed" {
        assert!(
            Instant::now() < deadline,
            "the row never reached crashed: {}",
            db_state(&pool, &profile_id)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let (state, exit_code, pid, pgid): (String, Option<i64>, Option<i64>, Option<i64>) = rt
        .block_on(async {
            sqlx::query_as("SELECT state,exit_code,pid,pgid FROM runtimes WHERE profile_id=?1")
                .bind(&profile_id)
                .fetch_one(&pool)
                .await
        })
        .expect("runtime row");
    assert_eq!(state, "crashed");
    assert_eq!(
        exit_code,
        Some(3),
        "the monitor must record the kernel exit code"
    );
    assert_eq!(pid, None, "a crashed runtime keeps no process lease");
    assert_eq!(pgid, None, "a crashed runtime keeps no process lease");
    assert_eq!(final_state(&app, &profile_id), RuntimeState::Crashed);
    let (proxy_port, inbound_tag, outbound_key, rule_tag): (
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = rt
        .block_on(async {
            sqlx::query_as(
                "SELECT proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag \
                 FROM runtimes WHERE profile_id=?1",
            )
            .bind(&profile_id)
            .fetch_one(&pool)
            .await
        })
        .expect("runtime row");
    assert_eq!(proxy_port, None, "a terminal row keeps no proxy port");
    assert_eq!(inbound_tag, None, "a terminal row keeps no inbound tag");
    assert_eq!(outbound_key, None, "a terminal row keeps no outbound key");
    assert_eq!(rule_tag, None, "a terminal row keeps no rule tag");
    let ref_count: Option<i64> = rt
        .block_on(async {
            sqlx::query_scalar("SELECT ref_count FROM proxy_outbounds WHERE outbound_key=?1")
                .bind("out:crash")
                .fetch_optional(&pool)
                .await
        })
        .expect("outbound refcount");
    assert_eq!(
        ref_count,
        Some(0),
        "the crashed runtime must release its outbound reference"
    );
    assert!(
        kernel_processes(&format!("rt-{profile_id}")).is_empty(),
        "a crashed runtime must not leave a kernel process"
    );

    // 外部观察者读的是 `event_log`：转移顺序可重放，终态事件带退出码。
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut events = runtime_events(&pool, &profile_id);
    while events.len() < 4 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
        events = runtime_events(&pool, &profile_id);
    }
    let kinds: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "runtime.starting",
            "runtime.running",
            "runtime.stopping",
            "runtime.crashed"
        ]
    );
    let crashed = &events.last().expect("crashed event").1;
    assert_eq!(crashed["state"], "crashed");
    assert_eq!(crashed["exit_code"], 3);
}

// VER-RUNTIME-002
/// 成功启动写 `running`，停止写 `stopped`；两条路径上控制面读到的状态与行一致。
#[test]
fn a_successful_start_and_stop_keep_the_row_in_step_with_the_runtime() {
    if !cfg!(target_os = "macos") {
        eprintln!(
            "skipped: the seatbelt gate only confirms on macOS; a script kernel cannot sandbox on Linux"
        );
        return;
    }
    let (_directory, root, pool, profile_id, kernel) = fixture("db-running");
    let app = state(&root, pool.clone(), Some(kernel));
    let rt = runtime();

    let started = rt
        .block_on(profiles::start(&app, &profile_id))
        .expect("start");
    assert_eq!(started.state, RuntimeState::Running);
    assert_eq!(db_state(&pool, &profile_id), "running");
    assert_eq!(final_state(&app, &profile_id), RuntimeState::Running);

    let stopped = rt
        .block_on(profiles::stop(&app, &profile_id, "req-db-consistency"))
        .expect("stop");
    assert_eq!(stopped.state, RuntimeState::Stopped);
    assert_eq!(db_state(&pool, &profile_id), "stopped");
    assert_eq!(final_state(&app, &profile_id), RuntimeState::Stopped);
    assert!(
        kernel_processes(&format!("rt-{profile_id}")).is_empty(),
        "a stopped runtime must not leave a kernel process"
    );

    // 3. 启动失败（可执行文件无法 spawn）：控制面写 `failed`，与快照一致。
    let unspawnable = root.join("unspawnable.sh");
    std::fs::write(&unspawnable, "#!/bin/sh\nexit 0\n").expect("write");
    let failing = state(&root, pool.clone(), Some(unspawnable));
    let error = rt
        .block_on(profiles::start(&failing, &profile_id))
        .expect_err("an unspawnable kernel must fail closed");
    assert_eq!(error.code.as_str(), "RUNTIME_SPAWN_FAILED");
    assert_eq!(db_state(&pool, &profile_id), "failed");
    assert_eq!(final_state(&failing, &profile_id), RuntimeState::Failed);
    assert!(
        kernel_processes(&format!("rt-{profile_id}")).is_empty(),
        "a failed start must not leave a kernel process"
    );
}

// VER-RUNTIME-002
/// 内核文件缺失：拒绝启动，不写运行时行（也就没有中间态），不留子进程或代理资源。
#[test]
fn a_missing_kernel_is_refused_without_a_runtime_row() {
    let (_directory, root, pool, profile_id, _kernel) = fixture("db-failed");
    let app = state(&root, pool.clone(), Some(root.join("missing-kernel")));
    let rt = runtime();

    let error = rt
        .block_on(profiles::start(&app, &profile_id))
        .expect_err("a missing kernel must fail closed");
    assert_eq!(error.code.as_str(), "KERNEL_NOT_FOUND");
    // 内核解析在写运行时行之前就失败：既不是 `running`，也不是半途的 `starting`。
    let rows: i64 = rt
        .block_on(async {
            sqlx::query_scalar("SELECT count(*) FROM runtimes WHERE profile_id=?1")
                .bind(&profile_id)
                .fetch_one(&pool)
                .await
        })
        .expect("count runtime rows");
    assert_eq!(rows, 0, "a refused launch must not write a runtime row");
    assert_eq!(final_state(&app, &profile_id), RuntimeState::Stopped);

    let runtime_id = format!("rt-{profile_id}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !kernel_processes(&runtime_id).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        kernel_processes(&runtime_id).is_empty(),
        "a failed start must not leave a kernel process"
    );
    assert!(
        !root
            .join("profiles")
            .join(&profile_id)
            .join("runtime.json")
            .exists(),
        "a failed start must not leave a runtime lease"
    );
    let outbounds: i64 = rt
        .block_on(async {
            sqlx::query_scalar("SELECT count(*) FROM proxy_outbounds")
                .fetch_one(&pool)
                .await
        })
        .expect("count outbounds");
    assert_eq!(
        outbounds, 0,
        "a failed start must not reference an outbound"
    );
}
