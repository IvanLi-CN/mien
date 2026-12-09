//! 服务端无沙箱启动的包含性探针（`SECURITY.md` 5.3）。
//!
//! 无沙箱内核与沙箱生效时的爆炸半径不同：它没有 Chromium 的命名空间沙箱兜底，
//! 因此服务端只在显式 `ALLOW_UNSANDBOXED=1` **且**这个探针通过时才允许启动。
//!
//! 探针要回答的是「以内核身份能不能够到控制面机密」，而当前 spawn 路径让内核
//! 继承控制面 UID。所以默认实现按真实身份直接尝试读取两个受保护文件：
//!
//! - 任一文件可读：内核（同 UID）同样可读，包含性不成立 → 拒绝；
//! - 文件不存在：无法确认边界 → 拒绝；
//! - 两者都不可读：包含性成立。
//!
//! 这是一个诚实的失败关闭实现：同 UID 部署永远过不了，只有部署注入一个能证明
//! 独立 UID/网络边界的探针（[`AppState::with_containment`]）时无沙箱模式才会启动。
//!
//! [`AppState::with_containment`]: crate::state::AppState::with_containment

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mien_core::CoreError;
use mien_core::error::ErrorCode;
use mien_core::secrets::MASTER_KEY_PATH;

/// 服务端默认包含性探针：按真实身份尝试读取控制面机密与数据库。
#[derive(Debug, Clone)]
pub struct ServerContainment {
    secrets: PathBuf,
    database: PathBuf,
}

impl ServerContainment {
    /// `<data_root>/secrets/master.key` 与 `<data_root>/mien.db`。
    #[must_use]
    pub fn new(data_root: &Path) -> Self {
        Self {
            secrets: data_root.join(MASTER_KEY_PATH),
            database: data_root.join("mien.db"),
        }
    }

    /// 受保护文件清单；顺序只影响诊断文本。
    #[must_use]
    pub fn protected_paths(&self) -> [&Path; 2] {
        [&self.secrets, &self.database]
    }

    /// 管理 API 边界：以内核身份尝试连接，能连上就拒绝。
    ///
    /// 默认探针与内核共享同一个 UID（`RuntimeSupervisor` 不切换身份），所以
    /// 这里的连接结果就是内核身份的结果。部署把内核放到独立 UID/网络边界时
    /// 必须注入自己的探针（[`AppState::with_containment`]），不能复用本实现。
    fn check_management_api(&self, runtime_id: &str, api: SocketAddr) -> Result<(), CoreError> {
        if !api.ip().is_loopback() {
            return Err(not_contained(format!(
                "the management API boundary cannot be confirmed for non-loopback {api} (runtime {runtime_id})"
            )));
        }
        match TcpStream::connect_timeout(&api, Duration::from_secs(1)) {
            Ok(_) => Err(not_contained(format!(
                "an unsandboxed kernel shares the control-plane identity and can reach the management API at {api} (runtime {runtime_id})"
            ))),
            Err(_) => Ok(()),
        }
    }
}

fn not_contained(message: String) -> CoreError {
    CoreError::validation(ErrorCode::SandboxUnavailable, message)
}

impl mien_core::runtime::ContainmentProbe for ServerContainment {
    fn probe(&self, runtime_id: &str, management_api: Option<SocketAddr>) -> Result<(), CoreError> {
        if let Some(api) = management_api {
            self.check_management_api(runtime_id, api)?;
        }
        for path in self.protected_paths() {
            match std::fs::File::open(path) {
                Ok(_) => {
                    return Err(not_contained(format!(
                        "an unsandboxed kernel shares the control-plane identity and can read {} (runtime {runtime_id})",
                        path.display()
                    )));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    return Err(not_contained(format!(
                        "the containment boundary cannot be confirmed: {} does not exist (runtime {runtime_id})",
                        path.display()
                    )));
                }
                Err(_) => {}
            }
        }
        tracing::warn!(
            runtime_id,
            "the containment probe passed; an unsandboxed kernel is starting under an independent boundary"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mien_core::runtime::ContainmentProbe;

    /// 同 UID 的默认部署：控制面能读的机密，无沙箱内核也能读 → 拒绝。
    #[test]
    fn a_shared_uid_deployment_is_never_contained() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("secrets")).expect("secrets dir");
        std::fs::write(dir.path().join(MASTER_KEY_PATH), b"secret").expect("master key");
        std::fs::write(dir.path().join("mien.db"), b"db").expect("database");
        let probe = ServerContainment::new(dir.path());
        let error = probe.probe("rt-1", None).expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("can read"));
    }

    /// 文件缺失同样不能确认边界，不能当成通过。
    #[test]
    fn a_missing_protected_file_cannot_confirm_containment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let probe = ServerContainment::new(dir.path());
        let error = probe.probe("rt-1", None).expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("does not exist"));
    }

    /// 管理 API 可达时，同 UID 内核也必然可达，包含性不成立。
    #[test]
    fn a_reachable_management_api_is_never_contained() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let api = listener.local_addr().expect("api addr");
        let dir = tempfile::tempdir().expect("tempdir");
        let probe = ServerContainment::new(dir.path());
        let error = probe
            .probe("rt-1", Some(api))
            .expect_err("a reachable API must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(
            error.to_string().contains("management API"),
            "the refusal must name the management API: {error}"
        );
    }

    /// 管理 API 不可达时继续检查受保护文件，不能把「端口关闭」当成全部边界。
    #[test]
    fn an_unreachable_management_api_falls_through_to_the_file_probe() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let api = listener.local_addr().expect("api addr");
        drop(listener);
        let dir = tempfile::tempdir().expect("tempdir");
        let probe = ServerContainment::new(dir.path());
        let error = probe
            .probe("rt-1", Some(api))
            .expect_err("missing files must still refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("does not exist"));
    }

    /// 非回环管理 API 不是合法边界，不能静默通过。
    #[test]
    fn a_non_loopback_management_api_cannot_be_confirmed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let probe = ServerContainment::new(dir.path());
        let error = probe
            .probe("rt-1", Some("192.0.2.1:1234".parse().expect("addr")))
            .expect_err("non-loopback must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("non-loopback"));
    }
}
