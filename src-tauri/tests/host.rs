//! 宿主装配测试：真实数据根、迁移、档案命令与运行时失败路径。
//!
//! 命令层经由 `AppState` 直接验证；`MIEN_KERNEL_BIN` 未设置时内核解析必须返回
//! `KERNEL_NOT_FOUND`，不允许静默通过。

#[path = "../src/state.rs"]
#[allow(dead_code)]
mod state;

use mien_core::domain::profile::ProfileStatus;
use mien_core::runtime::RuntimeState;
use state::{AppState, CreateProfileInput, UpdateProfileInput};
use tempfile::tempdir;

fn state(directory: &tempfile::TempDir) -> AppState {
    AppState::open_at_with_kernel(directory.path().join("data"), None).expect("host state")
}

/// 测试直接读写同一个库，避免为主机二进制暴露仅测试用的仓储访问器。
async fn pool(data_root: &std::path::Path) -> sqlx::SqlitePool {
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", data_root.join("mien.db").display()))
        .await
        .expect("test pool")
}

#[test]
fn opens_the_database_and_reports_the_schema_version() {
    let directory = tempdir().expect("temporary directory");
    let state = state(&directory);
    assert_eq!(state.schema_version(), 10);
    assert!(state.data_root().join("mien.db").is_file());
}

#[test]
fn creates_lists_and_updates_profiles() {
    let directory = tempdir().expect("temporary directory");
    let state = state(&directory);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let created = state
            .create_profile(CreateProfileInput {
                name: "desktop".into(),
                fingerprint: None,
                mode: None,
                start_url: Some("https://example.com".into()),
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        assert_eq!(created.profile.status, ProfileStatus::Active);
        assert!(created.direct, "a profile without a proxy is direct");
        assert!(!created.limitations.is_empty(), "manifest limitations");
        assert!(created.runtime.is_none());

        let listed = state
            .list_profiles(mien_core::domain::profile::ProfileQuery {
                limit: Some(10),
                status: Some(ProfileStatus::Active),
                ..Default::default()
            })
            .await
            .expect("list");
        assert_eq!(listed.items.len(), 1);
        assert_eq!(listed.items[0].profile.name, "desktop");

        let updated = state
            .update_profile(
                &created.profile.id.0,
                UpdateProfileInput {
                    name: Some("renamed".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("update");
        assert_eq!(updated.profile.name, "renamed");
        assert_eq!(
            updated.profile.fingerprint.seed, created.profile.fingerprint.seed,
            "update must not rotate the seed"
        );
    });
}

/// `PRD-FR-009`：主机对齐预设 —— macOS 宿主默认 macOS 画像。
///
/// 桌面端在 `fingerprint: None` 时走 `FingerprintSpec::host_aligned()`（`REQ-FP-008`）。
/// 这条默认值是「默认主机对齐」这一承诺的落点，必须有人钉住：换成写死的平台，
/// 或者让调用方自己传，都会让用户在不知情的情况下拿到跨系统画像。
#[test]
fn a_desktop_profile_defaults_to_the_macos_persona() {
    let directory = tempdir().expect("temporary directory");
    let state = state(&directory);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let created = state
            .create_profile(CreateProfileInput {
                name: "host-aligned".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        assert_eq!(
            created.profile.fingerprint.platform,
            mien_core::fingerprint::spec::Platform::host().expect("supported host"),
            "a profile created without a fingerprint must take the host persona"
        );
        assert_eq!(
            created.profile.fingerprint.platform,
            mien_core::fingerprint::spec::Platform::Macos,
            "the desktop build runs on macOS, so the host persona is macOS"
        );
    });
}

#[test]
fn status_filter_hides_archived_profiles() {
    let directory = tempdir().expect("temporary directory");
    let state = state(&directory);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        state
            .create_profile(CreateProfileInput {
                name: "active-only".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        let archived = state
            .create_profile(CreateProfileInput {
                name: "archived".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        sqlx::query(
            "UPDATE profiles SET status='archived',archived_at='2026-01-01T00:00:00Z' WHERE id=?1",
        )
        .bind(&archived.profile.id.0)
        .execute(&pool(state.data_root()).await)
        .await
        .expect("archive");

        let active = state
            .list_profiles(mien_core::domain::profile::ProfileQuery {
                limit: Some(10),
                status: Some(ProfileStatus::Active),
                ..Default::default()
            })
            .await
            .expect("list active");
        assert_eq!(active.items.len(), 1);
        assert_eq!(active.items[0].profile.name, "active-only");
    });
}

#[test]
fn runtime_status_and_stop_are_safe_before_any_start() {
    let directory = tempdir().expect("temporary directory");
    let state = state(&directory);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let created = state
            .create_profile(CreateProfileInput {
                name: "idle".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        let status = state
            .runtime_status(&created.profile.id.0)
            .await
            .expect("status");
        assert_eq!(status.state, RuntimeState::Stopped);
        assert_eq!(
            status.isolation,
            mien_core::runtime::Isolation::Unknown,
            "never claim enforced isolation without evidence"
        );
        let stopped = state
            .stop_runtime(&created.profile.id.0)
            .await
            .expect("stop");
        assert_eq!(stopped.state, RuntimeState::Stopped);
    });
}

/// `MIEN_KERNEL_BIN` 未设置时，启动必须在解析内核阶段失败且不改写隔离结论。
#[test]
fn runtime_start_without_a_kernel_reports_kernel_not_found() {
    let directory = tempdir().expect("temporary directory");
    if std::env::var_os("MIEN_KERNEL_BIN").is_some() {
        eprintln!("skipped: MIEN_KERNEL_BIN is set in this environment");
        return;
    }
    let state = state(&directory);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let created = state
            .create_profile(CreateProfileInput {
                name: "no-kernel".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        let error = state
            .start_runtime(&created.profile.id.0, false)
            .await
            .expect_err("missing kernel must fail closed");
        assert_eq!(error.code_str(), "KERNEL_NOT_FOUND");
        let status = state
            .runtime_status(&created.profile.id.0)
            .await
            .expect("status");
        assert_eq!(status.state, RuntimeState::Stopped);
    });
}

/// 显式配置不存在的内核路径同样必须 fail-closed，而不是回退到 direct 模式成功。
#[test]
fn runtime_start_with_a_missing_kernel_bin_fails_closed() {
    let directory = tempdir().expect("temporary directory");
    let missing = directory.path().join("no-such-kernel");
    let state =
        AppState::open_at_with_kernel(directory.path().join("data"), Some(missing)).expect("state");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let created = state
            .create_profile(CreateProfileInput {
                name: "missing-kernel".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        let error = state
            .start_runtime(&created.profile.id.0, false)
            .await
            .expect_err("missing kernel must fail closed");
        assert_eq!(error.code_str(), "KERNEL_NOT_FOUND");
    });
}

/// 有代理绑定但引擎尚未落地时必须是 `PROXY_ENGINE_NOT_READY`，不得走 direct。
#[test]
fn proxy_bound_profiles_are_refused_until_the_engine_exists() {
    let directory = tempdir().expect("temporary directory");
    let state = state(&directory);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let profile = state
            .create_profile(CreateProfileInput {
                name: "proxy-bound".into(),
                fingerprint: None,
                mode: None,
                start_url: None,
                notes: None,
                automation_api: None,
                group_id: None,
                tags: Vec::new(),
                proxy_id: None,
                kernel_version: None,
            })
            .await
            .expect("create");
        // 直连档案没有代理绑定；这里直接写一条带绑定的行以验证 fail-closed 分支，
        // 不依赖尚未落地的代理命令。
        let pool = pool(state.data_root()).await;
        sqlx::query("INSERT INTO proxies (id,name,kind,server,port,config_ciphertext,credential_fields_json,created_at,updated_at) VALUES ('proxy-1','p','vless','127.0.0.1',443,x'00','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')")
            .execute(&pool)
            .await
            .expect("seed proxy");
        sqlx::query("UPDATE profiles SET proxy_id='proxy-1' WHERE id=?1")
            .bind(&profile.profile.id.0)
            .execute(&pool)
            .await
            .expect("bind proxy");

        let error = state
            .start_runtime(&profile.profile.id.0, false)
            .await
            .expect_err("proxy binding without an engine must fail closed");
        assert_eq!(error.code_str(), "PROXY_ENGINE_NOT_READY");
    });
}

// ---------------------------------------------------------------------------
// VER-RUNTIME-004：运行时只比对安装记录里的 `binary_sha256`
// ---------------------------------------------------------------------------

/// 循环睡住的脚本内核；桌面端启动不需要真实 Chromium。
#[cfg(target_os = "macos")]
fn script_kernel(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// 按桌面安装流程登记一次安装：发布资产摘要 + 解包后的可执行文件摘要。
#[cfg(target_os = "macos")]
async fn install_kernel(state: &AppState, executable: &std::path::Path) {
    state
        .install_kernel(
            &state.manifest_kernel_version(),
            executable,
            &state.manifest_asset_sha256(),
        )
        .await
        .expect("install");
    state
        .record_kernel_executable(&state.manifest_kernel_version(), executable)
        .await
        .expect("record executable");
}

#[cfg(target_os = "macos")]
async fn create_direct_profile(state: &AppState, name: &str) -> String {
    state
        .create_profile(CreateProfileInput {
            name: name.into(),
            fingerprint: None,
            mode: None,
            start_url: None,
            notes: None,
            automation_api: None,
            group_id: None,
            tags: Vec::new(),
            proxy_id: None,
            kernel_version: None,
        })
        .await
        .expect("create")
        .profile
        .id
        .0
}

/// 命令行带该运行时 id 的进程；内核校验失败时一个也不该出现。
#[cfg(target_os = "macos")]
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

/// 拒绝启动之后：没有子进程、没有代理资源、没有运行时记录或中间态行。
#[cfg(target_os = "macos")]
async fn assert_refused_without_residue(state: &AppState, profile_id: &str) {
    let runtime_id = format!("rt-{profile_id}");
    assert!(
        kernel_processes(&runtime_id).is_empty(),
        "a refused launch must not leave a kernel process"
    );
    assert!(
        !state
            .data_root()
            .join("profiles")
            .join(profile_id)
            .join("runtime.json")
            .exists(),
        "a refused launch must not leave a runtime lease"
    );
    assert!(
        state
            .runtime_events()
            .iter()
            .all(|event| event.payload.runtime_id != runtime_id),
        "a refused launch must not emit a runtime event"
    );
    assert!(
        !state.proxy_engine_attached(),
        "the shared engine must not start before the kernel is verified"
    );
    let status = state.runtime_status(profile_id).await.expect("status");
    assert_eq!(
        status.state,
        RuntimeState::Stopped,
        "a refused launch must not record a runtime"
    );
    let pool = state.pool();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM runtimes WHERE profile_id=?1")
        .bind(profile_id)
        .fetch_one(pool)
        .await
        .expect("count runtime rows");
    assert_eq!(
        rows, 0,
        "a refused launch must not write an intermediate runtime row"
    );
    let outbounds: i64 = sqlx::query_scalar("SELECT count(*) FROM proxy_outbounds")
        .fetch_one(pool)
        .await
        .expect("count outbounds");
    assert_eq!(
        outbounds, 0,
        "a refused launch must not reference a shared outbound"
    );
}

// VER-RUNTIME-004
/// 只改发布资产摘要、`binary_sha256` 仍匹配时必须启动。
///
/// 清单的 `sha256` 只是发布资产摘要；运行时的准入证据是安装记录里的
/// 解包后可执行文件摘要。
#[cfg(target_os = "macos")]
#[test]
fn a_changed_asset_digest_with_a_matching_binary_digest_still_starts() {
    let directory = tempdir().expect("temporary directory");
    let kernel = script_kernel(directory.path(), "kernel.sh");
    let state = AppState::open_at_with_kernel(directory.path().join("data"), Some(kernel.clone()))
        .expect("host state");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let profile_id = create_direct_profile(&state, "changed-asset").await;
        install_kernel(&state, &kernel).await;
        // 只改发布资产摘要：运行时不得因此拒绝启动。
        let rewritten = "b".repeat(64);
        sqlx::query("UPDATE kernel_installs SET asset_sha256=?1 WHERE version=?2 AND platform=?3")
            .bind(&rewritten)
            .bind(state.manifest_kernel_version())
            .bind(state.manifest_platform())
            .execute(state.pool())
            .await
            .expect("rewrite the asset digest");

        let started = state
            .start_runtime(&profile_id, false)
            .await
            .expect("a matching binary digest must start even when the asset digest changed");
        assert_eq!(started.state, RuntimeState::Running);
        let status = state.runtime_status(&profile_id).await.expect("status");
        assert_eq!(status.state, RuntimeState::Running);
        assert_eq!(
            status.proxy_port, None,
            "a direct launch creates no proxy inbound"
        );
        let stopped = state.stop_runtime(&profile_id).await.expect("stop");
        assert_eq!(stopped.state, RuntimeState::Stopped);
    });
}

// VER-RUNTIME-004
/// 已安装文件缺失：`KERNEL_NOT_FOUND`，且没有子进程、代理资源或运行时记录。
#[cfg(target_os = "macos")]
#[test]
fn a_missing_kernel_file_is_kernel_not_found_without_residue() {
    let directory = tempdir().expect("temporary directory");
    let kernel = script_kernel(directory.path(), "kernel.sh");
    let state = AppState::open_at_with_kernel(directory.path().join("data"), Some(kernel.clone()))
        .expect("host state");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let profile_id = create_direct_profile(&state, "missing-kernel").await;
        install_kernel(&state, &kernel).await;
        std::fs::remove_file(&kernel).expect("remove the installed kernel");

        let error = state
            .start_runtime(&profile_id, false)
            .await
            .expect_err("a missing kernel must fail closed");
        assert_eq!(error.code_str(), "KERNEL_NOT_FOUND");
        assert_refused_without_residue(&state, &profile_id).await;
    });
}

// VER-RUNTIME-004
/// 可执行文件被替换：摘要与安装记录不符即 `KERNEL_CHECKSUM_MISMATCH`，
/// 即使发布资产摘要仍然匹配。
#[cfg(target_os = "macos")]
#[test]
fn a_swapped_executable_is_a_checksum_mismatch_even_when_the_asset_digest_matches() {
    let directory = tempdir().expect("temporary directory");
    let kernel = script_kernel(directory.path(), "kernel.sh");
    let state = AppState::open_at_with_kernel(directory.path().join("data"), Some(kernel.clone()))
        .expect("host state");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let profile_id = create_direct_profile(&state, "swapped-kernel").await;
        install_kernel(&state, &kernel).await;
        std::fs::write(&kernel, "#!/bin/sh\nexit 0\n").expect("swap the executable");
        // 发布资产摘要仍是清单里的那个值：失败只能来自可执行文件摘要。
        let asset: String = sqlx::query_scalar(
            "SELECT asset_sha256 FROM kernel_installs WHERE version=?1 AND platform=?2",
        )
        .bind(state.manifest_kernel_version())
        .bind(state.manifest_platform())
        .fetch_one(state.pool())
        .await
        .expect("install record");
        assert_eq!(asset, state.manifest_asset_sha256());

        let error = state
            .start_runtime(&profile_id, false)
            .await
            .expect_err("a swapped executable must fail closed");
        assert_eq!(error.code_str(), "KERNEL_CHECKSUM_MISMATCH");
        assert_refused_without_residue(&state, &profile_id).await;
    });
}
