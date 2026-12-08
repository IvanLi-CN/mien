//! 停止路径的持久化与审计：强制终止、`proxy_*` 同事务清空、引用归零。
//!
//! 假内核是忽略 `SIGTERM` 的 `/bin/sh` 脚本，停止宽限设成 200ms，因此用例在
//! 亚秒级触发 `SIGKILL`；不需要真实 Chromium，也不依赖 `MIEN_KERNEL_BIN`。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mien_core::domain::profile::{CreateProfile, ProfileMode};
use mien_core::fingerprint::spec::{FingerprintSpec, Platform};
use mien_core::ports::repository::ProfileRepository;
use mien_core::runtime::probe::process_group_alive;
use mien_core::runtime::{RestartPolicy, RuntimeOptions, RuntimeState};
use mien_core::storage::sqlite::SqliteProfileRepository;
use mien_server::profiles;
use mien_server::state::AppState;
use sqlx::SqlitePool;
use tempfile::TempDir;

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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

async fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "stub never signalled readiness: {path:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn seed_runtime(pool: &SqlitePool, profile_id: &str, runtime_id: &str, key: &str) {
    sqlx::query(
        "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,pid,pgid,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag,updated_at) \
         VALUES (?1,?2,'running','headful','enforced','enforced',1,1,34567,?3,?4,?5,'2026-01-01T00:00:00.000Z')",
    )
    .bind(runtime_id)
    .bind(profile_id)
    .bind(format!("rt:{profile_id}:in"))
    .bind(key)
    .bind(format!("rt:{profile_id}:rule"))
    .execute(pool)
    .await
    .expect("runtime row");
    sqlx::query(
        "INSERT INTO proxy_outbounds (outbound_key,route_key_json,ref_count,created_at,updated_at) \
         VALUES (?1,'{}',1,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
    )
    .bind(key)
    .execute(pool)
    .await
    .expect("outbound row");
}

/// VER-RUNTIME-011：超时强杀写审计；四个绑定同事务清空；零引用行被删除；
/// 共享引擎不在这个路径里被停止（本用例没有引擎，进程内引用保持为零）。
#[test]
fn a_forced_stop_settles_proxy_state_and_records_an_audit_event() {
    let rt = runtime();
    let dir = TempDir::new().expect("temp dir");
    let pool = mien_core::storage::open_and_migrate(&dir.path().join("mien.db")).expect("migrate");
    let state = AppState::new(dir.path(), Some(pool.clone()));
    let repository = SqliteProfileRepository::new(pool.clone(), dir.path()).expect("repository");
    let profile = rt
        .block_on(repository.insert(CreateProfile {
            name: "forced-teardown".into(),
            fingerprint: FingerprintSpec::fresh(Platform::Macos).expect("fingerprint"),
            start_url: None,
            proxy_id: None,
            notes: None,
            kernel_version: "148".into(),
            mode: ProfileMode::Headful,
            automation_api: false,
        }))
        .expect("profile");
    let runtime_id = format!("rt-{}", profile.id.0);

    let ready = dir.path().join("stubborn.ready");
    let binary = script(
        dir.path(),
        "stubborn.sh",
        &format!(
            "#!/bin/sh\ntrap '' TERM INT\n: >'{ready}'\nwhile :; do sleep 1; done\n",
            ready = ready.display()
        ),
    );
    let digest = mien_core::kernel::registry::binary_sha256(&binary).expect("digest");
    let mut options = RuntimeOptions::new(
        runtime_id.clone(),
        profile.id.clone(),
        &binary,
        digest,
        dir.path().join("profiles").join(&profile.id.0),
    );
    // 脚本无法沙箱；Linux 的命名空间闸门因此放行。
    options.manifest_sandbox_kind = "none".into();
    options.sandbox = unsandboxed_server_gate();
    options.direct = true;
    options.restart = RestartPolicy::none();
    options.stop_timeout = Duration::from_millis(200);
    let snapshot = rt
        .block_on(state.supervisor().start(options))
        .expect("fake kernel starts");
    let pid = snapshot.pid.expect("pid");
    rt.block_on(wait_for(&ready));

    rt.block_on(seed_runtime(
        &pool,
        &profile.id.0,
        &runtime_id,
        "out:teardown",
    ));

    let view = rt
        .block_on(profiles::stop(&state, &profile.id.0, "req-forced-stop"))
        .expect("stop");
    assert_eq!(view.state, RuntimeState::Stopped);

    let row: (
        String,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = rt
        .block_on(async {
            sqlx::query_as(
                "SELECT state,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag \
                 FROM runtimes WHERE profile_id=?1",
            )
            .bind(&profile.id.0)
            .fetch_one(&pool)
            .await
        })
        .expect("runtime row");
    assert_eq!(row.0, "stopped");
    assert_eq!(row.1, None, "the port binding must be cleared");
    assert_eq!(row.2, None, "the inbound tag must be cleared");
    assert_eq!(row.3, None, "the outbound key must be cleared");
    assert_eq!(row.4, None, "the rule tag must be cleared");

    let ref_count: Option<i64> = rt
        .block_on(async {
            sqlx::query_scalar("SELECT ref_count FROM proxy_outbounds WHERE outbound_key=?1")
                .bind("out:teardown")
                .fetch_optional(&pool)
                .await
        })
        .expect("refcount");
    assert_eq!(
        ref_count,
        Some(0),
        "the count drops to zero; the row stays as a retry marker because no engine can confirm the Xray removal"
    );

    let audit: (String, String) = rt
        .block_on(async {
            sqlx::query_as(
                "SELECT event_type,metadata_json FROM audit_events WHERE profile_id=?1 \
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(&profile.id.0)
            .fetch_one(&pool)
            .await
        })
        .expect("audit row");
    assert_eq!(
        audit.0, "runtime.stopped",
        "the forced stop uses the existing runtime.stopped event type"
    );
    let metadata: serde_json::Value =
        serde_json::from_str(&audit.1).expect("audit metadata is JSON");
    assert_eq!(metadata["forced"], serde_json::Value::Bool(true));

    assert!(
        !process_group_alive(pid as i32),
        "the whole process group must be gone after a forced stop"
    );

    // 幂等重试：绑定已空，不会重复递减，也不会再写一条强制终止审计。
    let retried = rt
        .block_on(profiles::stop(
            &state,
            &profile.id.0,
            "req-forced-stop-retry",
        ))
        .expect("retry");
    assert_eq!(retried.state, RuntimeState::Stopped);
    let audits: i64 = rt
        .block_on(async {
            sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE profile_id=?1")
                .bind(&profile.id.0)
                .fetch_one(&pool)
                .await
        })
        .expect("count");
    assert_eq!(audits, 1, "a retry must not duplicate the audit event");

    let _ = std::fs::remove_dir_all(dir.path());
}
