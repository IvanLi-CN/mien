//! 控制面启动对账：遗留的运行时行不得在重启后继续声称 `running`。
//!
//! 覆盖 `REQ-RUNTIME-012` 的数据库侧：`RuntimeSupervisor::reconcile` 只处理
//! `runtime.json` 与进程；`mien-server` 过去从不把结果写回 `runtimes`，于是
//! `docker kill` 后行永久停留在 `running`。这里钉住启动路径的落库行为，以及
//! 没有元数据的残留行也必须落定。
//!
//! 真实内核不在本测试范围内；它只断言数据库与元数据两层的一致性。

use mien_server::state::AppState;
use sqlx::SqlitePool;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// 一个已迁移的数据根，含一个 `running` 的档案与运行时行。
fn seeded_root() -> (TempDir, SqlitePool) {
    let dir = TempDir::new().expect("temp dir");
    let pool = mien_core::storage::open_and_migrate(&dir.path().join("mien.db")).expect("migrate");
    let rt = runtime();
    rt.block_on(async {
        sqlx::query(
            "INSERT INTO profiles (id,name,fingerprint_json,fingerprint_schema,kernel_version,mode,status,automation_api,created_at,updated_at) \
             VALUES ('prof-1','seeded','{}',1,'148','headful','active',0,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .execute(&pool)
        .await
        .expect("profile row");
        sqlx::query(
            "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,pid,pgid,started_at,updated_at) \
             VALUES ('rt-prof-1','prof-1','running','headful','enforced','enforced',4242,4242,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .execute(&pool)
        .await
        .expect("runtime row");
    });
    (dir, pool)
}

fn row(pool: &SqlitePool) -> (String, Option<i64>, Option<i64>, String) {
    runtime()
        .block_on(async {
            sqlx::query_as::<_, (String, Option<i64>, Option<i64>, String)>(
                "SELECT state,pid,pgid,last_known_isolation FROM runtimes WHERE profile_id='prof-1'",
            )
            .fetch_one(pool)
            .await
        })
        .expect("runtime row")
}

/// A `running` row whose `runtime.json` is gone must not survive a boot: the
/// kernel cannot be claimed as running without metadata, so the row settles to a
/// terminal state and its pid/pgid are cleared.
#[test]
fn boot_settles_a_running_row_without_metadata() {
    let (dir, pool) = seeded_root();
    assert_eq!(row(&pool).0, "running");

    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);

    let (state_after, pid, pgid, isolation) = row(&pool);
    assert_eq!(
        state_after, "stopped",
        "a restart must not leave a phantom `running` row"
    );
    assert_eq!(pid, None, "a settled row must not keep a pid");
    assert_eq!(pgid, None, "a settled row must not keep a pgid");
    assert_eq!(
        isolation, "enforced",
        "last_known_isolation is the last successful running verdict and must survive"
    );
}

/// A terminal row is untouched: reconciliation only repairs claims that a
/// restart invalidated, and must not rewrite history for `stopped`/`crashed`.
#[test]
fn boot_leaves_terminal_rows_alone() {
    let (dir, pool) = seeded_root();
    runtime().block_on(async {
        sqlx::query(
            "UPDATE runtimes SET state='stopped', pid=NULL, pgid=NULL WHERE profile_id='prof-1'",
        )
        .execute(&pool)
        .await
        .expect("settle");
    });

    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);

    let (state_after, pid, pgid, isolation) = row(&pool);
    assert_eq!(state_after, "stopped");
    assert_eq!(pid, None);
    assert_eq!(pgid, None);
    assert_eq!(isolation, "enforced");
}

/// No database is not an error: a host that could not open storage still boots.
#[test]
fn boot_without_database_is_a_no_op() {
    let dir = TempDir::new().expect("temp dir");
    let state = AppState::new(dir.path(), None);
    mien_server::profiles::reconcile_runtimes_on_boot(&state);
}

// ---------------------------------------------------------------------------
// VER-RUNTIME-012：中断行的代理绑定、引用与端口租约
// ---------------------------------------------------------------------------

/// 一个绝不存在的 PID：对账走「内核已退出」分支。
const DEAD_PID: u32 = 4_000_000;

/// 一个带完整代理绑定的档案与运行时行；`state` 是控制面被强杀时留在库里的状态。
fn seeded_proxy_root(state: &str, pid: u32, port: u16) -> (TempDir, SqlitePool) {
    let dir = TempDir::new().expect("temp dir");
    let pool = mien_core::storage::open_and_migrate(&dir.path().join("mien.db")).expect("migrate");
    runtime().block_on(async {
        sqlx::query(
            "INSERT INTO profiles (id,name,fingerprint_json,fingerprint_schema,kernel_version,mode,status,automation_api,created_at,updated_at) \
             VALUES ('prof-1','seeded','{}',1,'148','headful','active',0,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .execute(&pool)
        .await
        .expect("profile row");
        sqlx::query(
            "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,pid,pgid,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag,updated_at) \
             VALUES ('rt-prof-1','prof-1',?1,'headful','enforced','enforced',?2,?2,?3,'rt:prof-1:in','out:shared','rt:prof-1:rule','2026-01-01T00:00:00.000Z')",
        )
        .bind(state)
        .bind(i64::from(pid))
        .bind(i64::from(port))
        .execute(&pool)
        .await
        .expect("runtime row");
        sqlx::query(
            "INSERT INTO proxy_outbounds (outbound_key,route_key_json,ref_count,created_at,updated_at) \
             VALUES ('out:shared','{}',1,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .execute(&pool)
        .await
        .expect("outbound row");
    });
    (dir, pool)
}

/// 上一次控制面留下的 `runtime.json`。
fn seed_metadata(root: &Path, state: &str, pid: u32, port: u16) {
    let directory = root.join("profiles").join("prof-1");
    std::fs::create_dir_all(&directory).expect("metadata dir");
    let metadata = serde_json::json!({
        "runtime_id": "rt-prof-1",
        "profile_id": "prof-1",
        "binary": "/nonexistent/mien-kernel",
        "data_dir": directory,
        "mode": "headful",
        "isolation": "enforced",
        "direct": false,
        "proxy_port": port,
        "pid": pid,
        "pgid": pid,
        "cdp_port": null,
        "state": state,
    });
    std::fs::write(
        directory.join("runtime.json"),
        serde_json::to_vec_pretty(&metadata).expect("metadata"),
    )
    .expect("write metadata");
}

/// `state,pid,pgid,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag`。
type ProxyRow = (
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn proxy_row(pool: &SqlitePool) -> ProxyRow {
    runtime()
        .block_on(async {
            sqlx::query_as::<_, ProxyRow>(
                "SELECT state,pid,pgid,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag \
                 FROM runtimes WHERE profile_id='prof-1'",
            )
            .fetch_one(pool)
            .await
        })
        .expect("runtime row")
}

fn outbound_refs(pool: &SqlitePool) -> i64 {
    runtime()
        .block_on(async {
            sqlx::query_scalar::<_, i64>(
                "SELECT ref_count FROM proxy_outbounds WHERE outbound_key='out:shared'",
            )
            .fetch_one(pool)
            .await
        })
        .expect("outbound ref count")
}

fn terminal(state: &str) -> bool {
    matches!(state, "stopped" | "crashed" | "failed")
}

/// 一个「记录里的 PID 已退出、但进程组还有活成员」的进程组；返回 `(pgid, child)`。
fn orphaned_group(root: &Path) -> (u32, u32) {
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
        !mien_core::runtime::probe::process_alive(pgid),
        "the recorded PID must be gone; only its group survives"
    );
    assert!(
        mien_core::runtime::probe::process_group_has_live(pgid as i32),
        "the orphaned group must still have a live member"
    );
    (pgid, child_pid)
}

/// `VER-RUNTIME-012`：`stopping` 中段强杀后，启动对账完成清理，端口、四个绑定
/// 与引用在同一事务里释放，且第二次启动不会重复递减。
#[test]
fn a_mid_stopping_kill_releases_its_binding_exactly_once() {
    let (dir, pool) = seeded_proxy_root("stopping", DEAD_PID, 41400);
    seed_metadata(dir.path(), "stopping", DEAD_PID, 41400);
    assert_eq!(proxy_row(&pool).0, "stopping");
    assert_eq!(outbound_refs(&pool), 1);

    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);

    let row = proxy_row(&pool);
    assert!(
        terminal(&row.0),
        "an interrupted stop must settle, got {}",
        row.0
    );
    assert_eq!(row.1, None, "a settled row must drop its pid");
    assert_eq!(row.2, None, "a settled row must drop its pgid");
    assert_eq!(row.3, None, "the port lease must be released");
    assert!(
        row.4.is_none() && row.5.is_none() && row.6.is_none(),
        "all four bindings must be cleared"
    );
    assert_eq!(outbound_refs(&pool), 0, "the reference is released");
    assert!(
        !dir.path()
            .join("profiles")
            .join("prof-1")
            .join("runtime.json")
            .exists(),
        "settled metadata must be removed"
    );

    // 第二次启动没有可清理的行：绑定已空，不得再递减一次。
    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);
    assert_eq!(outbound_refs(&pool), 0, "a second boot must not decrement");
}

/// `VER-RUNTIME-012`：无法确认旧进程退出时，行保持 `stopping`，端口、四个绑定
/// 与引用都保留；确认退出后完成清理且只递减一次。
#[test]
fn an_unconfirmed_exit_keeps_the_lease_and_releases_it_once_confirmed() {
    // 生产里这个 socket 是引擎仍持有的入站；行保留绑定时它不会被释放。
    let held = std::net::TcpListener::bind("127.0.0.1:0").expect("hold the inbound port");
    let port = held.local_addr().expect("port").port();
    let (dir, pool) = seeded_proxy_root("running", DEAD_PID, port);
    let (pgid, child_pid) = orphaned_group(dir.path());
    // 库里与元数据都记的是旧内核的进程组：PID 已退出，组里还有成员。
    runtime().block_on(async {
        sqlx::query("UPDATE runtimes SET pid=?1, pgid=?1 WHERE profile_id='prof-1'")
            .bind(i64::from(pgid))
            .execute(&pool)
            .await
            .expect("runtime pid");
    });
    seed_metadata(dir.path(), "running", pgid, port);

    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);

    let row = proxy_row(&pool);
    assert_eq!(
        row.0, "stopping",
        "an unconfirmed exit must keep the row stopping"
    );
    assert_eq!(row.1, Some(i64::from(pgid)), "the pid evidence is kept");
    assert_eq!(row.2, Some(i64::from(pgid)), "the pgid evidence is kept");
    assert_eq!(row.3, Some(i64::from(port)), "the port lease is kept");
    assert!(
        row.4.is_some() && row.5.is_some() && row.6.is_some(),
        "all four bindings are kept"
    );
    assert_eq!(outbound_refs(&pool), 1, "the reference is kept");
    assert!(
        dir.path()
            .join("profiles")
            .join("prof-1")
            .join("runtime.json")
            .exists(),
        "metadata is kept until the exit is confirmed"
    );
    assert!(
        mien_core::runtime::probe::process_alive(child_pid),
        "the group member must survive"
    );
    // 旧绑定仍占着端口时，新档案的分配（绑定 0）拿不到它。
    let fresh = std::net::TcpListener::bind("127.0.0.1:0").expect("allocate a new port");
    assert_ne!(
        fresh.local_addr().expect("fresh port").port(),
        port,
        "a new profile must not get the retained port"
    );
    drop(fresh);

    // 确认退出后才结算：端口与绑定被释放，引用只递减一次。
    mien_core::runtime::probe::signal_process_group(pgid as i32, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while mien_core::runtime::probe::process_group_has_live(pgid as i32)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !mien_core::runtime::probe::process_group_has_live(pgid as i32),
        "the group must be gone before the exit is confirmed"
    );

    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);
    let row = proxy_row(&pool);
    assert!(
        terminal(&row.0),
        "a confirmed exit settles the row, got {}",
        row.0
    );
    assert_eq!(row.3, None, "the port lease is released");
    assert_eq!(outbound_refs(&pool), 0, "the reference is released once");
    assert!(
        !dir.path()
            .join("profiles")
            .join("prof-1")
            .join("runtime.json")
            .exists(),
        "settled metadata must be removed"
    );

    // 第三次启动不得重复递减。
    let state = AppState::new(dir.path(), Some(pool.clone()));
    mien_server::profiles::reconcile_runtimes_on_boot(&state);
    assert_eq!(outbound_refs(&pool), 0, "a third boot must not decrement");

    // 租约释放后，这个端口重新可分配。
    drop(held);
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("the released port is allocatable");
}
