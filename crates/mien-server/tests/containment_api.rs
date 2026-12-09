//! `VER-PROXY-017` 服务端无沙箱包含性：默认探针必须面对真实引擎管理 API。
//!
//! 这不是桌面页面探针：它在无头服务端里按内核身份（默认部署与内核同 UID）
//! 尝试连接共享引擎的管理 API。管理 API 可达即说明内核身份可达，包含性不成立，
//! 启动必须被 `SANDBOX_UNAVAILABLE` 拒绝。用例先由同 UID 的子进程证明这条路径
//! 真的可达，再把同一个端口交给 [`ServerContainment`]。
//!
//! 缺少 `MIEN_XRAY_BIN` 时打印显式跳过原因，不做静默通过。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use mien_core::error::ErrorCode;
use mien_core::proxy::engine::EngineProcess;
use mien_core::runtime::ContainmentProbe;
use mien_server::profiles::containment::ServerContainment;
use sha2::{Digest, Sha256};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn sha256(path: &Path) -> String {
    format!(
        "{:x}",
        Sha256::digest(std::fs::read(path).expect("readable"))
    )
}

/// 与内核相同身份的子进程：同 UID 下能连上管理 API。
fn kernel_identity_reaches(port: u16) -> bool {
    std::process::Command::new("bash")
        .arg("-c")
        .arg(format!("exec 3<>/dev/tcp/127.0.0.1/{port}"))
        .status()
        .expect("bash is available")
        .success()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_default_containment_probe_refuses_the_real_engine_management_api() {
    let Some(xray) = env_path("MIEN_XRAY_BIN") else {
        println!("skipped: MIEN_XRAY_BIN not set; the server containment probe was not exercised");
        return;
    };
    assert!(xray.is_file(), "MIEN_XRAY_BIN is not a file: {xray:?}");

    let engine = EngineProcess::start(&xray, &sha256(&xray))
        .await
        .expect("the shared engine starts");
    let api = SocketAddr::from(([127, 0, 0, 1], engine.api_port()));
    assert!(
        kernel_identity_reaches(api.port()),
        "the kernel identity (same UID) must reach the live management API at {api}; \
         otherwise this test would not exercise the boundary"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("secrets")).expect("secrets dir");
    std::fs::write(dir.path().join("secrets/master.key"), b"secret").expect("master key");
    std::fs::write(dir.path().join("mien.db"), b"db").expect("database");

    let probe = ServerContainment::new(dir.path());
    let error = probe
        .probe("rt-ver-proxy-017", Some(api))
        .expect_err("a reachable management API must refuse the launch");
    assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
    assert!(
        error.to_string().contains("management API"),
        "the refusal must name the management API: {error}"
    );
    println!(
        "[ver-proxy-017] server=unsandboxed management_api={api} kernel_identity=reachable verdict={}",
        error.code().as_str()
    );
}
