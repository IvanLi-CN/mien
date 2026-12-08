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
use std::path::{Path, PathBuf};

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
}

fn not_contained(message: String) -> CoreError {
    CoreError::validation(ErrorCode::SandboxUnavailable, message)
}

impl mien_core::runtime::ContainmentProbe for ServerContainment {
    fn probe(&self, runtime_id: &str) -> Result<(), CoreError> {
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
        let error = probe.probe("rt-1").expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("can read"));
    }

    /// 文件缺失同样不能确认边界，不能当成通过。
    #[test]
    fn a_missing_protected_file_cannot_confirm_containment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let probe = ServerContainment::new(dir.path());
        let error = probe.probe("rt-1").expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("does not exist"));
    }
}
