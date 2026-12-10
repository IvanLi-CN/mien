//! 沙箱准入：在创建任何代理资源或启动内核之前得出 `isolation` 结论。
//!
//! SPEC REQ-RUNTIME-014 / REQ-FP-019 的顺序是硬约束，因此这个模块不碰代理引擎，
//! 也不碰进程：它只看宿主形态、清单声明的 `sandbox_kind` 与服务端的显式开关。
//! 两个调用点共用同一份判定：
//!
//! - [`crate::runtime::starter::StartProfile::start`] 在 `ProxyAttach::attach`
//!   之前调用，代理入站/出站/路由因此只会在结论之后存在；
//! - [`crate::runtime::supervisor::RuntimeSupervisor::start`] 在创建运行时记录、
//!   准入槽位与子进程之前再调用一次，绕过启动用例的调用方同样无法拉起内核。
//!
//! 桌面端没有无沙箱例外：无法确认 seatbelt/restricted-token 时一律
//! `SANDBOX_UNAVAILABLE`。服务端只有显式 `ALLOW_UNSANDBOXED=1` **且**包含性
//! 探针通过时才降级为 `isolation=unsandboxed`。

use std::{net::SocketAddr, sync::Arc};

use crate::error::{CoreError, ErrorCode};

use super::probe;
use super::state::Isolation;

/// 宿主形态。只有服务端可能获得无沙箱例外。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Server,
    Desktop,
}

/// 包含性探针：无沙箱内核必须证明够不到控制面机密与管理面。
///
/// `Ok(())` 表示包含性成立；任何 `Err` 都让准入失败关闭，错误文本只作为诊断，
/// 不进入契约。服务端默认实现见 `mien_server::profiles::containment`。
pub trait ContainmentProbe: Send + Sync {
    /// `management_api` 是本次启动可见的共享引擎管理 API；`Some` 时探针必须
    /// 证明内核身份连不上它，否则返回错误。
    fn probe(&self, runtime_id: &str, management_api: Option<SocketAddr>) -> Result<(), CoreError>;
}

impl<F> ContainmentProbe for F
where
    F: Fn(&str) -> Result<(), CoreError> + Send + Sync,
{
    fn probe(&self, runtime_id: &str, management_api: Option<SocketAddr>) -> Result<(), CoreError> {
        if management_api.is_some() {
            return Err(CoreError::validation(
                ErrorCode::SandboxUnavailable,
                "a closure containment probe cannot prove the management API boundary",
            ));
        }
        self(runtime_id)
    }
}

/// 服务端无沙箱门禁。
///
/// `allow_unsandboxed` 只能来自服务端的 `ALLOW_UNSANDBOXED=1`；桌面端构造出的
/// 门禁永远没有例外，也没有包含性探针。
#[derive(Clone)]
pub struct SandboxGate {
    host: HostKind,
    allow_unsandboxed: bool,
    containment: Option<Arc<dyn ContainmentProbe>>,
    /// 宿主已有的共享引擎管理 API；`None` 表示本次启动没有管理面。
    management_api: Option<SocketAddr>,
}

impl std::fmt::Debug for SandboxGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxGate")
            .field("host", &self.host)
            .field("allow_unsandboxed", &self.allow_unsandboxed)
            .field("containment", &self.containment.is_some())
            .field("management_api", &self.management_api)
            .finish()
    }
}

impl SandboxGate {
    /// 桌面端：没有无沙箱例外，也没有包含性探针。
    #[must_use]
    pub fn desktop() -> Self {
        Self {
            host: HostKind::Desktop,
            allow_unsandboxed: false,
            containment: None,
            management_api: None,
        }
    }

    /// 服务端：`ALLOW_UNSANDBOXED` 与包含性探针都由部署提供。
    #[must_use]
    pub fn server(allow_unsandboxed: bool, containment: Option<Arc<dyn ContainmentProbe>>) -> Self {
        Self {
            host: HostKind::Server,
            allow_unsandboxed,
            containment,
            management_api: None,
        }
    }

    /// 把宿主上已存在的共享引擎管理 API 交给包含性探针。
    ///
    /// 直连档案也可能与一个正在运行的共享引擎共存，所以调用方按宿主实际状态
    /// 传入，而不是只按本次档案是否代理推断。
    #[must_use]
    pub fn with_management_api(mut self, management_api: Option<SocketAddr>) -> Self {
        self.management_api = management_api;
        self
    }

    #[must_use]
    pub fn host(&self) -> HostKind {
        self.host
    }

    /// 是否显式允许无沙箱内核；桌面端恒为 `false`。
    #[must_use]
    pub fn allows_unsandboxed(&self) -> bool {
        self.allow_unsandboxed
    }

    /// 机制无法确认时的唯一出口：服务端显式开关 + 包含性探针。
    fn unsandboxed(&self, runtime_id: &str, reason: &str) -> Result<SandboxAdmission, CoreError> {
        if self.host == HostKind::Desktop {
            return Err(sandbox_unavailable(&format!(
                "{reason}; desktop has no unsandboxed exception"
            )));
        }
        if !self.allow_unsandboxed {
            return Err(sandbox_unavailable(&format!(
                "{reason}; the server requires ALLOW_UNSANDBOXED=1"
            )));
        }
        let Some(containment) = &self.containment else {
            return Err(sandbox_unavailable(&format!(
                "{reason}; no containment probe is configured"
            )));
        };
        containment
            .probe(runtime_id, self.management_api)
            .map_err(|error| {
                sandbox_unavailable(&format!("{reason}; the containment probe failed: {error}"))
            })?;
        let warning = format!(
            "{reason}; ALLOW_UNSANDBOXED=1 and the containment probe allow this launch with isolation=unsandboxed"
        );
        tracing::warn!(
            runtime_id,
            warning = %warning,
            "launching a kernel without a confirmed sandbox"
        );
        Ok(SandboxAdmission {
            isolation: Isolation::Unsandboxed,
            warning: Some(warning),
        })
    }
}

/// 一次准入的结论；只能由 [`admit`] 构造。
///
/// `isolation` 永远不是 `unknown`：SPEC 只把 `unknown` 留给没有成功运行时记录
/// 或历史迁移行，新启动必须给出 `enforced` 或显式授权的 `unsandboxed`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxAdmission {
    isolation: Isolation,
    warning: Option<String>,
}

impl SandboxAdmission {
    #[must_use]
    pub fn isolation(&self) -> Isolation {
        self.isolation
    }

    /// 本次启动是否走了服务端无沙箱例外。
    #[must_use]
    pub fn is_unsandboxed(&self) -> bool {
        matches!(self.isolation, Isolation::Unsandboxed)
    }

    /// 无沙箱启动的警告文本；`enforced` 时为 `None`。
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }
}

fn sandbox_unavailable(message: &str) -> CoreError {
    CoreError::validation(ErrorCode::SandboxUnavailable, message)
}

/// 按清单 `sandbox_kind` 与宿主门禁得出本次启动的隔离结论。
///
/// 任何无法确认的宿主都在这里失败关闭；调用方必须在创建代理资源与子进程之前
/// 调用它，并且只在 `Ok` 之后继续。
///
/// # Errors
/// [`ErrorCode::SandboxUnavailable`]：机制无法确认且没有可用的服务端例外。
pub fn admit(
    sandbox_kind: &str,
    gate: &SandboxGate,
    runtime_id: &str,
) -> Result<SandboxAdmission, CoreError> {
    if sandbox_kind == "none" {
        // 清单自己声明构件没有内核级沙箱（`docs/contracts/kernel-manifest.schema.json`）。
        return gate.unsandboxed(
            runtime_id,
            "the kernel manifest declares no sandbox mechanism",
        );
    }
    match confirm_mechanism(sandbox_kind) {
        Ok(()) => Ok(SandboxAdmission {
            isolation: Isolation::Enforced,
            warning: None,
        }),
        Err(error) => gate.unsandboxed(runtime_id, &error.to_string()),
    }
}

/// 确认清单声明的机制在当前宿主上可用。
fn confirm_mechanism(sandbox_kind: &str) -> Result<(), CoreError> {
    #[cfg(target_os = "linux")]
    {
        // Linux 只承认 `namespace`；`seatbelt` 之类的跨平台声明不构成许可。
        if sandbox_kind != "namespace" {
            return Err(sandbox_unavailable(&format!(
                "the manifest declares `{sandbox_kind}`, which is not the Linux namespace sandbox"
            )));
        }
        probe::probe_linux_sandbox_host()
    }
    #[cfg(not(target_os = "linux"))]
    {
        // `probe_macos_sandbox` 只在 macOS + `seatbelt` 时成功；其他平台与未知
        // 机制都返回 `SANDBOX_UNAVAILABLE`，这里不改写它的行为。
        probe::probe_macos_sandbox(sandbox_kind).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passing() -> Arc<dyn ContainmentProbe> {
        Arc::new(|_: &str| Ok(()))
    }

    fn failing() -> Arc<dyn ContainmentProbe> {
        Arc::new(|_: &str| {
            Err(CoreError::validation(
                ErrorCode::SandboxUnavailable,
                "the kernel can read the control-plane secrets",
            ))
        })
    }

    /// KERNEL-008 / RT-011：只有清单自己声明 `none` 才跳过机制确认。
    /// 声明了一个本机不认识的机制时，走的是同一拒绝路径，而不是当作无沙箱放行。
    #[test]
    fn only_a_declared_none_manifest_skips_sandbox_verification() {
        let gate = SandboxGate::server(false, Some(passing()));
        let error = admit("not-a-sandbox", &gate, "rt-unknown").unwrap_err();
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
    }

    /// REQ-RUNTIME-014：`sandbox_kind=none` 在桌面端没有例外。
    #[test]
    fn a_none_manifest_is_refused_on_desktop() {
        let error = admit("none", &SandboxGate::desktop(), "rt-desktop").unwrap_err();
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("no unsandboxed exception"));
    }

    /// REQ-RUNTIME-014：服务端没有 `ALLOW_UNSANDBOXED` 时同样拒绝。
    #[test]
    fn a_none_manifest_needs_the_explicit_server_switch() {
        let gate = SandboxGate::server(false, Some(passing()));
        let error = admit("none", &gate, "rt-server").unwrap_err();
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("ALLOW_UNSANDBOXED=1"));
    }

    /// 显式开关不能替代包含性探针。
    #[test]
    fn the_server_switch_without_a_containment_probe_is_refused() {
        let gate = SandboxGate::server(true, None);
        let error = admit("none", &gate, "rt-server").unwrap_err();
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("no containment probe"));
    }

    /// 包含性探针失败时仍然是 `SANDBOX_UNAVAILABLE`。
    #[test]
    fn a_failing_containment_probe_refuses_the_launch() {
        let gate = SandboxGate::server(true, Some(failing()));
        let error = admit("none", &gate, "rt-server").unwrap_err();
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("containment probe failed"));
        assert!(error.to_string().contains("control-plane secrets"));
    }

    /// 服务端显式开关 + 包含性探针通过：`unsandboxed` 并带警告文本。
    #[test]
    fn the_server_gate_admits_an_audited_unsandboxed_launch() {
        let gate = SandboxGate::server(true, Some(passing()));
        let admission = admit("none", &gate, "rt-server").expect("admitted");
        assert_eq!(admission.isolation(), Isolation::Unsandboxed);
        assert!(admission.is_unsandboxed());
        let warning = admission.warning().expect("a warning is mandatory");
        assert!(warning.contains("isolation=unsandboxed"));
        assert!(warning.contains("ALLOW_UNSANDBOXED=1"));
    }

    /// 管理 API 必须交给探针；探针拒绝时无沙箱启动仍然失败关闭。
    #[test]
    fn the_server_gate_hands_the_management_api_to_the_probe() {
        struct ApiProbe;
        impl ContainmentProbe for ApiProbe {
            fn probe(
                &self,
                _runtime_id: &str,
                management_api: Option<SocketAddr>,
            ) -> Result<(), CoreError> {
                match management_api {
                    Some(api) => Err(CoreError::validation(
                        ErrorCode::SandboxUnavailable,
                        format!("the management API at {api} is reachable"),
                    )),
                    None => Ok(()),
                }
            }
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let api = listener.local_addr().expect("api addr");
        let gate =
            SandboxGate::server(true, Some(Arc::new(ApiProbe))).with_management_api(Some(api));
        let error = admit("none", &gate, "rt-server").expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("management API"));
    }

    /// 闭包探针只描述文件边界；面对管理 API 必须失败关闭，不能静默通过。
    #[test]
    fn a_closure_probe_cannot_skip_the_management_api_boundary() {
        let gate = SandboxGate::server(true, Some(passing()))
            .with_management_api(Some("127.0.0.1:1".parse().expect("addr")));
        let error = admit("none", &gate, "rt-server").expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::SandboxUnavailable);
        assert!(error.to_string().contains("management API"));
    }

    /// 未知机制不是许可；桌面端必须拒绝。
    #[test]
    fn an_unknown_mechanism_is_refused_on_desktop() {
        for kind in ["", "unknown", "namespace", "win32-restricted-token"] {
            let error = admit(kind, &SandboxGate::desktop(), "rt").unwrap_err();
            assert_eq!(
                error.code(),
                ErrorCode::SandboxUnavailable,
                "`{kind}` must fail closed"
            );
        }
    }

    /// macOS：seatbelt 可确认时写 `enforced`；其他机制仍拒绝。
    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_is_confirmed_on_macos() {
        let admission = admit("seatbelt", &SandboxGate::desktop(), "rt").expect("seatbelt");
        assert_eq!(admission.isolation(), Isolation::Enforced);
        assert!(admission.warning().is_none());
    }

    /// Linux：`namespace` 的结论来自真实的宿主探针；无法确认时桌面拒绝、
    /// 服务端只在显式门禁下降级。需要真实命名空间宿主，因此按平台门控。
    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_host_is_confirmed_or_refused_before_any_resource() {
        let desktop = SandboxGate::desktop();
        let server = SandboxGate::server(true, Some(passing()));
        match probe::probe_linux_sandbox_host() {
            Ok(()) => {
                assert_eq!(
                    admit("namespace", &desktop, "rt")
                        .expect("confirmed")
                        .isolation(),
                    Isolation::Enforced
                );
                assert_eq!(
                    admit("namespace", &server, "rt")
                        .expect("confirmed")
                        .isolation(),
                    Isolation::Enforced
                );
            }
            Err(_) => {
                assert_eq!(
                    admit("namespace", &desktop, "rt").unwrap_err().code(),
                    ErrorCode::SandboxUnavailable
                );
                assert_eq!(
                    admit("namespace", &server, "rt")
                        .expect("explicit server gate")
                        .isolation(),
                    Isolation::Unsandboxed
                );
            }
        }
    }
}
