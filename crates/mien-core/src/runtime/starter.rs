//! Profile start use case.
//!
//! Wires the admitted inputs into one supervised launch: the persisted profile,
//! the deterministic fingerprint [`LaunchPlan`], and the shared proxy engine.
//! Fingerprint flags are the kernel contract; network controls are a separate
//! runtime/proxy contract. A proxied launch refuses when the manifest cannot
//! declare DoH and IPv6 controls; a direct launch applies only the controls it
//! can point at and discloses the reduced assurance instead of claiming a
//! proxy-level fail-closed guarantee.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::domain::profile::{Profile, ProfileMode, ProfileStatus};
use crate::error::{CoreError, ErrorCode};
use crate::fingerprint::persona;
use crate::fingerprint::spec::Platform;
use crate::fingerprint::{
    CapabilityManifest, Enforcement, LaunchPlan, NetworkScope, build_launch_argv_for_mode,
};
use crate::proxy::gateway::proxy_server_arg;

use super::sandbox::{self, SandboxAdmission, SandboxGate};
use super::state::RuntimeState;
use super::supervisor::{
    RestartPolicy, RuntimeOptions, RuntimeSnapshot, RuntimeSupervisor, TransitionSource,
};

/// Proxy attachment returned by the shared engine for one runtime.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyAttachment {
    /// Loopback HTTP inbound port the kernel must use.
    pub port: u16,
    /// Stable key used to release the shared outbound.
    pub outbound_key: String,
}

impl std::fmt::Debug for ProxyAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyAttachment")
            .field("port", &self.port)
            .field("outbound_key", &"<redacted>")
            .finish()
    }
}

/// Engine side of the start path.
///
/// `Send + Sync` because a start request is awaited on a host async runtime and
/// the attachment is borrowed across awaits.
pub trait ProxyAttach: Send + Sync {
    fn attach(&self, runtime_id: &str) -> Result<ProxyAttachment, CoreError>;
    fn detach(&self, runtime_id: &str) -> Result<(), CoreError>;
}

/// One start request. `proxy` is required when the profile has a proxy binding.
pub struct StartProfile<'a> {
    pub profile: &'a Profile,
    pub binary: PathBuf,
    pub binary_sha256: String,
    pub manifest: &'a CapabilityManifest,
    pub data_root: PathBuf,
    pub sandbox_kind: String,
    /// 沙箱门禁：桌面端没有无沙箱例外，服务端由 `ALLOW_UNSANDBOXED` 与包含性探针决定。
    pub sandbox: SandboxGate,
    pub proxy: Option<&'a dyn ProxyAttach>,
    pub stop_timeout: Duration,
    /// 崩溃后的有界重启策略；`RestartPolicy::none()` 是最保守的选择。
    pub restart: RestartPolicy,
    /// 调用方是否已显式确认跨系统画像（`REQ-FP-008`）。
    ///
    /// 这是启动输入，不是默认值：宿主对齐的画像不需要它，跨系统画像没它
    /// 就被拒绝。调用方必须自己决定传什么，不能靠一个静默的 `Default`。
    pub persona_confirmed: bool,
}

impl std::fmt::Debug for StartProfile<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartProfile")
            .field("profile", &self.profile.id)
            .field("binary", &self.binary)
            .field("direct", &self.profile.proxy_id.is_none())
            .finish()
    }
}

/// Outcome of a successful start.
#[derive(Debug, Clone)]
pub struct StartedProfile {
    /// Supervised runtime snapshot.
    pub snapshot: RuntimeSnapshot,
    /// Deterministic launch plan the runtime used.
    pub launch: LaunchPlan,
    /// Runtime mode actually requested; never silently rewritten.
    pub mode: ProfileMode,
    /// UA scope the launch may claim; only `pseudo_headful` claims `chrome`.
    pub ua_scope: Option<&'static str>,
    /// Whether the response must disclose reduced assurance.
    pub reduced_assurance: bool,
    /// Proxy binding, when the profile is not direct.
    pub proxy: Option<ProxyAttachment>,
    /// Sandbox verdict reached before any proxy resource or process existed.
    pub sandbox: SandboxAdmission,
    /// Reduced-assurance reasons the UI/API must disclose.
    pub disclosures: Vec<String>,
}

impl StartProfile<'_> {
    /// Validate the profile, attach the proxy, and supervise the kernel.
    ///
    /// # Errors
    /// Non-active profiles, a mode the kernel manifest cannot support
    /// (`RUNTIME_MODE_UNSUPPORTED`), unverified fingerprints, a missing proxy
    /// engine, an unconfirmed cross-system persona (`FINGERPRINT_INVALID`), or
    /// a kernel that fails to start.
    pub async fn start(
        &self,
        supervisor: &RuntimeSupervisor,
        runtime_id: &str,
    ) -> Result<StartedProfile, CoreError> {
        if self.profile.status != ProfileStatus::Active {
            return Err(CoreError::InvalidTransition);
        }
        if self.profile.proxy_id.is_some() && self.proxy.is_none() {
            return Err(CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "the profile requires a proxy engine binding",
            ));
        }

        let data_dir = profile_data_dir(&self.data_root, &self.profile.id.0);
        let scope = if self.profile.proxy_id.is_some() {
            NetworkScope::Proxied
        } else {
            NetworkScope::Direct
        };

        // Mode resolution runs before any process or proxy resource exists: an
        // unsupported mode must not leave a half-built runtime behind.
        let mut launch = build_launch_argv_for_mode(
            &self.profile.fingerprint,
            self.manifest,
            &data_dir,
            self.profile.mode,
            scope,
        )?;
        // REQ-FP-008: a cross-system persona is refused before the profile
        // directory exists or a kernel process is spawned, unless the caller
        // passed the explicit confirmation. Host alignment is never assumed;
        // a caller that attached proxy resources owns releasing them on error.
        let persona = persona::admit_persona(
            Platform::host(),
            self.profile.fingerprint.platform,
            self.persona_confirmed,
        )?;
        std::fs::create_dir_all(&data_dir).map_err(|_| CoreError::Storage)?;
        let mut disclosures = Vec::new();
        persona.push_limitation(&mut disclosures);
        if let Some(limitation) = launch.limitation {
            disclosures.push(limitation.to_owned());
        }
        match scope {
            NetworkScope::Proxied => {
                // REQ-FP-017: both controls are required before the proxy is
                // attached. An `unsupported` manifest is legal, but a proxied
                // profile must not start and must not fall back to direct.
                for (name, status) in [
                    ("doh_mode", launch.network.doh_mode.status),
                    ("ipv6_mode", launch.network.ipv6_mode.status),
                ] {
                    if status != Enforcement::Declared {
                        return Err(CoreError::validation(
                            ErrorCode::KernelUnsupported,
                            format!("{name} cannot be enforced on this kernel"),
                        ));
                    }
                }
            }
            NetworkScope::Direct => {
                // REQ-FP-017: a direct launch applies what the kernel supports
                // and never claims proxy-level remote DNS, DoH or IPv6
                // fail-closed. The reduction is explicit, not inferred by the
                // caller from an absent flag.
                if launch.network.doh_mode.status == Enforcement::Unsupported {
                    disclosures.push(
                        "doh_mode=disabled is not enforced on this kernel; direct mode makes no DoH fail-closed claim"
                            .to_owned(),
                    );
                }
                if launch.network.ipv6_mode.status == Enforcement::Unsupported {
                    disclosures.push(
                        "ipv6_mode=block is not enforced for direct launches; the pinned kernel has no IPv6 block flag and no proxy path is created"
                            .to_owned(),
                    );
                }
            }
        }

        // REQ-RUNTIME-014: the verdict comes before every proxy resource and
        // before the kernel. `engine.attach` creates the outbound, the inbound
        // and the route, and its port is part of the kernel argv, so a refusal
        // after it would leave rows behind for a launch that never happened.
        // Mode and manifest capability refusals stay first: they are input
        // errors, not an environment verdict.
        let admission = sandbox::admit(&self.sandbox_kind, &self.sandbox, runtime_id)?;

        let proxy = match (self.profile.proxy_id.as_deref(), self.proxy) {
            (Some(_), Some(engine)) => Some(engine.attach(runtime_id)?),
            _ => None,
        };

        let mut options = RuntimeOptions::new(
            runtime_id,
            self.profile.id.clone(),
            self.binary.clone(),
            self.binary_sha256.clone(),
            data_dir,
        );
        options.manifest_sandbox_kind.clone_from(&self.sandbox_kind);
        options.sandbox = self.sandbox.clone();
        options.mode = self.profile.mode;
        options.headless_chrome_ua_patch = self.manifest.headless_chrome_ua_patch;
        options.automation_api = self.profile.automation_api;
        options.stop_timeout = self.stop_timeout;
        options.launch_args.clone_from(&launch.argv);
        options.restart = self.restart.clone();
        options.direct = proxy.is_none();
        options.proxy_ready = proxy.is_some();
        options.doh_disabled = launch.network.doh_mode.status == Enforcement::Declared;
        options.disable_non_proxied_udp = launch.network.disable_non_proxied_udp.value;
        match &proxy {
            Some(attachment) => {
                options.proxy_port = Some(attachment.port);
                let proxy_arg = format!("--proxy-server={}", proxy_server_arg(attachment.port));
                options.launch_args.push(proxy_arg.clone());
                launch.argv.push(proxy_arg);
            }
            None => disclosures
                .push("direct mode: no proxy-level DNS or fail-closed guarantee".to_owned()),
        }

        match supervisor.start(options).await {
            Ok(snapshot) => {
                let mode = launch.mode;
                let ua_scope = launch.ua_scope;
                let reduced_assurance = snapshot.reduced_assurance;
                Ok(StartedProfile {
                    snapshot,
                    launch,
                    mode,
                    ua_scope,
                    reduced_assurance,
                    proxy,
                    sandbox: admission,
                    disclosures,
                })
            }
            Err(error) => {
                if let (Some(engine), Some(_)) = (self.proxy, &proxy) {
                    let _ = engine.detach(runtime_id);
                }
                Err(error)
            }
        }
    }

    /// Tear down a runtime whose shared engine rebuild failed (REQ-RUNTIME-019);
    /// a direct runtime is untouched. Runs in three phases so the state machine
    /// reaches `stopping` before the proxy resources are dropped and only writes
    /// `failed` after the process group is confirmed gone.
    ///
    /// # Errors
    /// The teardown could not confirm that the kernel exited.
    pub async fn engine_teardown(
        &self,
        supervisor: &RuntimeSupervisor,
        runtime_id: &str,
    ) -> Result<RuntimeSnapshot, CoreError> {
        let record = supervisor.record(runtime_id).ok_or(CoreError::NotFound)?;
        let Some(engine) = self.proxy.filter(|_| self.profile.proxy_id.is_some()) else {
            return supervisor.stop(runtime_id).await;
        };
        if matches!(
            record.persistable_state(),
            RuntimeState::Stopped | RuntimeState::Failed
        ) {
            return Ok(record.snapshot());
        }
        // The monitor sees the process exit this teardown causes. It must settle
        // `failed`, not the `stopped` a user stop would produce (REQ-RUNTIME-019).
        record.mark_engine_failure();
        if record.persistable_state() == RuntimeState::Crashed {
            // Repeated crashes still sit on this same runtime id.
            record
                .transition_check(
                    RuntimeState::Starting,
                    None,
                    None,
                    TransitionSource::ControlPlane,
                )
                .or_else(|_| {
                    record.transition_check(
                        RuntimeState::Stopping,
                        None,
                        None,
                        TransitionSource::ControlPlane,
                    )
                })?;
        }
        if record.persistable_state() != RuntimeState::Stopping {
            record.mark_stop_requested();
            record.transition_check(
                RuntimeState::Stopping,
                None,
                None,
                TransitionSource::ControlPlane,
            )?;
        } else {
            record.mark_stop_requested();
        }
        // Phase 1: mark `stopping` so a control-plane kill here re-reconciles
        // the row instead of trusting a `running` claim.
        record.persist_state(RuntimeState::Stopping);
        // Phase 2: drop the proxy binding before the process group dies. A stop
        // racing this teardown may have released it already, which is fine.
        let _ = engine.detach(runtime_id);
        record.stop_process(self.stop_timeout).await?;
        record.transition_check(
            RuntimeState::Failed,
            Some(ErrorCode::ProxyEngineCrashed.as_str().to_owned()),
            Some("shared proxy engine rebuild window exhausted".into()),
            TransitionSource::ControlPlane,
        )?;
        record.release_permit();
        Ok(record.snapshot())
    }

    /// Stop the runtime and release its proxy binding.
    ///
    /// # Errors
    /// Unknown runtime or an engine that fails to release the binding.
    pub async fn stop(
        &self,
        supervisor: &RuntimeSupervisor,
        runtime_id: &str,
    ) -> Result<RuntimeSnapshot, CoreError> {
        let snapshot = supervisor.stop(runtime_id).await?;
        if let Some(engine) = self.proxy {
            if self.profile.proxy_id.is_some() {
                engine.detach(runtime_id)?;
            }
        }
        Ok(snapshot)
    }
}

/// The profile's data root, confined under the configured base directory.
fn profile_data_dir(data_root: &Path, profile_id: &str) -> PathBuf {
    data_root.join("profiles").join(profile_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::capability::{NetworkCapabilities, NetworkDohMode, NetworkIpv6Mode};
    use crate::fingerprint::load_pinned_manifest;
    use crate::runtime::probe::{process_belongs_to, process_group_alive};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct RecordingProxy {
        attached: Mutex<Vec<String>>,
        detached: Mutex<Vec<String>>,
        /// Shared-engine liveness as the runtime sees it. A failed engine refuses
        /// new bindings but keeps the ones it already holds for replay.
        failed: AtomicBool,
        /// Outbound key held by each attached runtime; `detach` removes it.
        held: Mutex<std::collections::BTreeMap<String, String>>,
        rebuilds: Mutex<usize>,
    }

    impl RecordingProxy {
        /// The shared engine exits: the proxy path fails closed before recovery.
        fn fail_closed(&self) {
            self.failed.store(true, Ordering::SeqCst);
        }

        /// A bounded rebuild succeeds. Replay restores only the bindings that
        /// are still held; a terminal runtime must not be re-attached.
        fn rebuild(&self) {
            self.failed.store(false, Ordering::SeqCst);
            *self.rebuilds.lock().expect("rebuild lock") += 1;
        }

        fn ref_count(&self) -> usize {
            self.held.lock().expect("held lock").len()
        }

        fn rebuild_count(&self) -> usize {
            *self.rebuilds.lock().expect("rebuild lock")
        }
    }

    impl ProxyAttach for RecordingProxy {
        fn attach(&self, runtime_id: &str) -> Result<ProxyAttachment, CoreError> {
            if self.failed.load(Ordering::SeqCst) {
                return Err(CoreError::validation(
                    ErrorCode::ProxyEngineNotReady,
                    "shared proxy engine is failed closed",
                ));
            }
            self.attached
                .lock()
                .expect("lock")
                .push(runtime_id.to_owned());
            self.held
                .lock()
                .expect("held lock")
                .insert(runtime_id.to_owned(), format!("out:{runtime_id}"));
            Ok(ProxyAttachment {
                port: 34567,
                outbound_key: format!("out:{runtime_id}"),
            })
        }

        fn detach(&self, runtime_id: &str) -> Result<(), CoreError> {
            self.detached
                .lock()
                .expect("lock")
                .push(runtime_id.to_owned());
            self.held.lock().expect("held lock").remove(runtime_id);
            Ok(())
        }
    }

    /// 测试用服务端门禁：显式 `ALLOW_UNSANDBOXED=1` 且包含性探针通过。
    ///
    /// 脚本内核无法沙箱（清单写 `sandbox_kind: none`），真实部署里只有显式
    /// 无沙箱开关 + 包含性探针才会启动；这些用例测的是启动顺序与 argv，不是
    /// 沙箱本身。
    fn unsandboxed_server_gate() -> SandboxGate {
        fn pass(_: &str) -> Result<(), CoreError> {
            Ok(())
        }
        SandboxGate::server(true, Some(std::sync::Arc::new(pass)))
    }

    fn profile(proxy_id: Option<&str>) -> Profile {
        use crate::fingerprint::spec::FingerprintSpec;
        Profile {
            id: crate::domain::profile::ProfileId::new(),
            name: "slice".into(),
            status: ProfileStatus::Active,
            fingerprint: FingerprintSpec::host_aligned().expect("host-aligned spec"),
            start_url: None,
            notes: None,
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

    fn unsupported_manifest() -> CapabilityManifest {
        let mut manifest = load_pinned_manifest().expect("manifest");
        manifest.network_controls = NetworkCapabilities {
            doh_mode: NetworkDohMode::Unsupported,
            ipv6_mode: NetworkIpv6Mode::Unsupported,
        };
        manifest
    }

    #[cfg(unix)]
    fn fake_kernel(dir: &Path) -> (PathBuf, String) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("kernel");
        std::fs::write(&path, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod kernel");
        let digest = crate::proxy::keys::sha256(&std::fs::read(&path).expect("read kernel"))
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        (path, digest)
    }

    #[test]
    fn proxy_binding_requires_an_engine() {
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(Some("proxy-1"));
        let request = StartProfile {
            profile: &profile,
            binary: "/nonexistent".into(),
            binary_sha256: String::new(),
            manifest: &manifest,
            data_root: std::env::temp_dir(),
            sandbox_kind: "seatbelt".into(),
            sandbox: SandboxGate::desktop(),
            proxy: None,
            stop_timeout: Duration::from_secs(1),
            restart: RestartPolicy::none(),
            persona_confirmed: false,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(std::env::temp_dir());
        let error = runtime
            .block_on(request.start(&supervisor, "rt-1"))
            .expect_err("must fail closed");
        assert_eq!(error.code(), ErrorCode::ProxyEngineNotReady);
    }

    /// REQ-FP-017: an `unsupported` manifest is legal, but a proxied profile
    /// must not start and must not fall back to direct.
    #[test]
    fn proxied_profiles_refuse_an_unsupported_manifest_before_attaching() {
        let manifest = unsupported_manifest();
        let profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let dir = tempfile::tempdir().expect("tempdir");
        let request = StartProfile {
            profile: &profile,
            binary: "/nonexistent".into(),
            binary_sha256: String::new(),
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "seatbelt".into(),
            sandbox: SandboxGate::desktop(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(1),
            restart: RestartPolicy::none(),
            persona_confirmed: false,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let error = runtime
            .block_on(request.start(&supervisor, "rt-unsupported"))
            .expect_err("must refuse");
        assert_eq!(error.code(), ErrorCode::KernelUnsupported);
        assert!(
            proxy.attached.lock().expect("lock").is_empty(),
            "a refused launch must not create a proxy resource"
        );
        assert!(
            supervisor.state("rt-unsupported").is_none(),
            "a refused launch must not create a runtime record"
        );
    }

    /// REQ-RUNTIME-014 / REQ-FP-019：沙箱结论先于代理资源、准入槽位与子进程。
    ///
    /// 门禁是参数，所以断言不依赖宿主能否确认某个机制：桌面端没有无沙箱例外，
    /// 服务端未开 `ALLOW_UNSANDBOXED` 时同样失败关闭。`attach` 不得被调用
    /// （没有出站/入站/路由），运行时记录与准入槽位不得创建，脚本内核也不得
    /// 被执行。
    #[cfg(unix)]
    #[test]
    fn a_sandbox_refusal_creates_no_proxy_resource_and_no_child() {
        // 清单声明构件没有内核级沙箱：任何宿主都无法确认它。
        assert_sandbox_refusal_creates_nothing(
            "none",
            SandboxGate::desktop(),
            "rt-refused-desktop",
        );
        assert_sandbox_refusal_creates_nothing(
            "none",
            SandboxGate::server(false, None),
            "rt-refused-server",
        );
        // Linux 只承认 `namespace`，跨平台的 `seatbelt` 声明因此不可确认。
        // macOS 能确认 seatbelt，行为确实不同，显式打印跳过原因。
        if cfg!(target_os = "macos") {
            eprintln!("skipped: macOS confirms the seatbelt declaration");
        } else {
            assert_sandbox_refusal_creates_nothing(
                "seatbelt",
                SandboxGate::server(false, None),
                "rt-refused-seatbelt",
            );
        }
    }

    /// 一次被拒绝的启动：零代理资源、零运行时记录、零准入槽位、无子进程。
    #[cfg(unix)]
    fn assert_sandbox_refusal_creates_nothing(
        sandbox_kind: &str,
        sandbox: SandboxGate,
        runtime_id: &str,
    ) {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("spawned");
        let binary = dir.path().join("kernel");
        std::fs::write(
            &binary,
            format!(
                "#!/bin/sh\ntouch {}\nwhile :; do sleep 1; done\n",
                marker.display()
            ),
        )
        .expect("kernel script");
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
            .expect("chmod kernel");
        let digest: String = crate::proxy::keys::sha256(&std::fs::read(&binary).expect("kernel"))
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();

        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: sandbox_kind.to_owned(),
            sandbox,
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(1),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let error = runtime
            .block_on(request.start(&supervisor, runtime_id))
            .expect_err("an unconfirmed sandbox must refuse");

        assert_eq!(
            error.code(),
            ErrorCode::SandboxUnavailable,
            "`{sandbox_kind}` must fail closed"
        );
        assert!(
            proxy.attached.lock().expect("lock").is_empty(),
            "a sandbox refusal must not create an outbound, inbound or route"
        );
        assert!(
            supervisor.state(runtime_id).is_none(),
            "a sandbox refusal must not create a runtime record"
        );
        assert_eq!(
            supervisor.admission().active(),
            0,
            "a sandbox refusal must not consume a slot"
        );
        assert!(!marker.exists(), "the kernel must not be spawned");
    }

    /// REQ-RUNTIME-014：机制可确认时启动并写 `isolation=enforced`。
    ///
    /// 只在 macOS 上可达：`probe_macos_sandbox` 要求 `seatbelt` 与
    /// `/usr/bin/sandbox-exec`，其他宿主走的是拒绝或服务端例外。
    #[cfg(target_os = "macos")]
    #[test]
    fn a_confirmed_sandbox_starts_with_isolation_enforced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(None);
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "seatbelt".into(),
            sandbox: SandboxGate::desktop(),
            proxy: None,
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let started = runtime
            .block_on(request.start(&supervisor, "rt-enforced"))
            .expect("a confirmed sandbox must start");
        assert_eq!(
            started.snapshot.isolation,
            crate::runtime::Isolation::Enforced
        );
        assert!(started.sandbox.warning().is_none());
        runtime
            .block_on(supervisor.stop("rt-enforced"))
            .expect("stop");
    }

    /// REQ-FP-017: direct launches apply what they can and never claim the
    /// proxy-level DoH/IPv6 controls the manifest cannot enforce.
    #[cfg(unix)]
    #[test]
    fn direct_profiles_launch_with_reduced_assurance_when_the_manifest_is_unsupported() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = unsupported_manifest();
        let profile = profile(None);
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: None,
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: false,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let started = runtime
            .block_on(request.start(&supervisor, "rt-direct"))
            .expect("direct launch");
        assert!(started.snapshot.direct);
        assert!(started.snapshot.reduced_assurance);
        assert!(started.proxy.is_none());
        assert_eq!(
            started.launch.network.doh_mode.status,
            Enforcement::Unsupported
        );
        assert_eq!(
            started.launch.network.ipv6_mode.status,
            Enforcement::Unsupported
        );
        assert!(
            started
                .disclosures
                .iter()
                .any(|line| line.contains("ipv6_mode=block is not enforced for direct launches")),
            "direct launches must disclose the IPv6 reduction: {:?}",
            started.disclosures
        );
        runtime
            .block_on(supervisor.stop("rt-direct"))
            .expect("stop");
    }

    /// REQ-FP-017: a manifest that declares both controls lets a proxied launch
    /// start; the proxy path and the profile preferences are the controls the
    /// declaration points at.
    #[cfg(unix)]
    #[test]
    fn proxied_profiles_launch_when_the_manifest_declares_the_controls() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: false,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let started = runtime
            .block_on(request.start(&supervisor, "rt-proxied"))
            .expect("proxied launch");
        assert!(!started.snapshot.direct);
        assert!(started.proxy.is_some());
        // 服务端显式无沙箱：结论是 `unsandboxed`，不是 `enforced`。
        assert_eq!(
            started.snapshot.isolation,
            crate::runtime::Isolation::Unsandboxed
        );
        assert!(started.sandbox.is_unsandboxed());
        assert_eq!(
            started.launch.network.doh_mode.status,
            Enforcement::Declared
        );
        assert_eq!(
            started.launch.network.ipv6_mode.status,
            Enforcement::Declared
        );
        assert!(
            started
                .launch
                .argv
                .iter()
                .any(|arg| arg.starts_with("--proxy-server=http://127.0.0.1:34567")),
            "the proxied launch must carry the loopback proxy path: {:?}",
            started.launch.argv
        );

        let profile_root = dir
            .path()
            .join("profiles")
            .join(&profile.id.0)
            .join("chrome");
        let local: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(profile_root.join("Local State"))
                .expect("Local State written"),
        )
        .expect("valid Local State");
        assert_eq!(local["dns_over_https"]["mode"], "off");
        let preferences: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(profile_root.join("Default/Preferences"))
                .expect("Preferences written"),
        )
        .expect("valid Preferences");
        assert_eq!(
            preferences["webrtc"]["ip_handling_policy"],
            "disable_non_proxied_udp"
        );

        runtime
            .block_on(request.stop(&supervisor, "rt-proxied"))
            .expect("stop");
        assert_eq!(
            proxy.detached.lock().expect("lock").as_slice(),
            ["rt-proxied".to_owned()]
        );
    }

    /// 与宿主不同的画像平台；用于覆盖跨系统路径而不依赖具体宿主。
    fn cross_system_platform() -> Platform {
        match Platform::host().expect("supported host") {
            Platform::Linux => Platform::Macos,
            _ => Platform::Linux,
        }
    }

    fn cross_system_profile() -> Profile {
        let mut profile = profile(None);
        profile.fingerprint.platform = cross_system_platform();
        profile.fingerprint.platform_version = match profile.fingerprint.platform {
            Platform::Windows => "10.0.0",
            Platform::Macos => "14.5",
            Platform::Linux => "6.8.0",
        }
        .to_owned();
        profile
    }

    /// REQ-FP-008: 未确认的跨系统画像在创建目录、代理资源或进程之前被拒绝。
    #[test]
    fn an_unconfirmed_cross_system_persona_is_refused_before_any_resource() {
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = cross_system_profile();
        let dir = tempfile::tempdir().expect("tempdir");
        let request = StartProfile {
            profile: &profile,
            // 故意使用不存在的可执行文件：拒绝必须发生在任何资源之前。
            binary: "/nonexistent".into(),
            binary_sha256: String::new(),
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: None,
            stop_timeout: Duration::from_secs(1),
            restart: RestartPolicy::none(),
            persona_confirmed: false,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let error = runtime
            .block_on(request.start(&supervisor, "rt-cross"))
            .expect_err("an unconfirmed cross-system persona must not start");
        assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
        assert_eq!(error.code_str(), "FINGERPRINT_INVALID");
        assert!(supervisor.state("rt-cross").is_none());
        assert!(
            !profile_data_dir(dir.path(), &profile.id.0).exists(),
            "a refused launch must not create the profile directory"
        );
    }

    /// REQ-FP-008: 确认后可以启动，但启动结果必须带上降低保证标记。
    #[cfg(unix)]
    #[test]
    fn a_confirmed_cross_system_launch_discloses_the_reduced_assurance_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = cross_system_profile();
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: None,
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let started = runtime
            .block_on(request.start(&supervisor, "rt-confirmed"))
            .expect("a confirmed cross-system launch is admitted");
        assert!(
            started
                .disclosures
                .iter()
                .any(|line| line.contains("Cross-system persona")),
            "a cross-system launch must disclose the reduction: {:?}",
            started.disclosures
        );
        runtime
            .block_on(supervisor.stop("rt-confirmed"))
            .expect("stop");
    }

    // VER-PROXY-022
    /// A live proxied kernel is torn down as `stopping` first: release the proxy
    /// binding, kill the process group, and only then record `failed`. No direct
    /// fallback is attempted and no `stopped`/`running` event follows.
    #[cfg(unix)]
    #[test]
    fn engine_teardown_settles_failed_only_after_the_stopping_cleanup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let started = runtime
            .block_on(request.start(&supervisor, "rt-engine"))
            .expect("proxied launch");
        assert_eq!(started.snapshot.state, RuntimeState::Running);
        assert_eq!(started.snapshot.proxy_port, Some(34567));
        let pgid = started.snapshot.pgid.expect("pgid");

        let snapshot = runtime
            .block_on(request.engine_teardown(&supervisor, "rt-engine"))
            .expect("engine teardown");

        assert_eq!(snapshot.state, RuntimeState::Failed);
        assert_eq!(
            snapshot.error_code.as_deref(),
            Some(ErrorCode::ProxyEngineCrashed.as_str())
        );
        assert!(
            !snapshot.direct,
            "a proxied runtime must never settle as a direct runtime"
        );
        assert_eq!(
            proxy.detached.lock().expect("lock").as_slice(),
            ["rt-engine".to_owned()],
            "the proxy binding is released before the kernel is killed"
        );
        assert!(
            !process_group_alive(pgid),
            "only a confirmed process-group exit may reach `failed`"
        );
        assert!(
            supervisor
                .active_runtimes()
                .iter()
                .all(|row| row.runtime_id != "rt-engine"),
            "no phantom running runtime may survive the teardown"
        );
        let kinds: Vec<String> = supervisor
            .events()
            .into_iter()
            .map(|event| event.kind)
            .collect();
        let stopping = kinds
            .iter()
            .position(|kind| kind == "runtime.stopping")
            .expect("stopping event");
        let failed = kinds
            .iter()
            .position(|kind| kind == "runtime.failed")
            .expect("failed event");
        assert!(
            stopping < failed,
            "events must go stopping -> failed: {kinds:?}"
        );
        assert!(
            !kinds.iter().any(|kind| kind == "runtime.stopped"),
            "exhaustion settles as failed, not stopped: {kinds:?}"
        );
    }

    // VER-RUNTIME-019 / VER-PROXY-022
    /// 已终态的运行时不会被一次成功的引擎重建复活：重建只重放仍持有的
    /// 绑定，不重新挂载、不拉起进程、不发新生命周期事件。
    #[cfg(unix)]
    #[test]
    fn a_successful_engine_rebuild_never_revives_a_terminal_runtime() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        runtime
            .block_on(request.start(&supervisor, "rt-terminal"))
            .expect("proxied launch");
        let failed = runtime
            .block_on(request.engine_teardown(&supervisor, "rt-terminal"))
            .expect("engine teardown");
        assert_eq!(failed.state, RuntimeState::Failed);
        assert_eq!(
            failed.error_code.as_deref(),
            Some(ErrorCode::ProxyEngineCrashed.as_str())
        );
        let events_after_failure = supervisor.events().len();
        let attached_after_failure = proxy.attached.lock().expect("lock").len();
        assert_eq!(proxy.ref_count(), 0, "teardown releases the reference");

        // 引擎窗口重新打开：重建只恢复存活绑定的资源。
        proxy.fail_closed();
        proxy.rebuild();
        assert_eq!(proxy.rebuild_count(), 1);
        assert_eq!(
            proxy.ref_count(),
            0,
            "a rebuilt engine must not re-acquire a released binding"
        );
        assert_eq!(
            proxy.attached.lock().expect("lock").len(),
            attached_after_failure,
            "a rebuilt engine must not re-attach a terminal runtime"
        );
        let snapshot = supervisor.state("rt-terminal").expect("record");
        assert_eq!(
            snapshot.state,
            RuntimeState::Failed,
            "a rebuilt engine must not revive a terminal state"
        );
        assert_eq!(snapshot.pid, None);
        assert!(
            !snapshot.direct,
            "a failed proxy runtime is never revived as direct egress"
        );
        assert_eq!(
            supervisor.events().len(),
            events_after_failure,
            "a rebuilt engine emits no new runtime lifecycle event"
        );
    }

    // VER-RUNTIME-019 / VER-PROXY-022
    /// 共享引擎崩溃时，活且可归属的内核保留 `running`、`proxy_port` 与引用；
    /// 代理路径失败关闭，新的代理启动被拒绝而不是回退直连。有界重建成功后
    /// 只重放仍持有的绑定，内核仍在原端口运行。
    #[cfg(unix)]
    #[test]
    fn a_live_proxied_runtime_keeps_its_port_and_reference_through_an_engine_rebuild() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let proxied_profile = profile(Some("proxy-1"));
        let other_profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let request = StartProfile {
            profile: &proxied_profile,
            binary: binary.clone(),
            binary_sha256: digest.clone(),
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        let started = runtime
            .block_on(request.start(&supervisor, "rt-rebuild"))
            .expect("proxied launch");
        assert_eq!(started.snapshot.state, RuntimeState::Running);
        assert_eq!(started.snapshot.proxy_port, Some(34567));
        let pid = started.snapshot.pid.expect("pid");
        let pgid = started.snapshot.pgid.expect("pgid");
        assert!(
            process_belongs_to(pid, &binary, "rt-rebuild"),
            "the live kernel must be attributable to this runtime"
        );
        assert_eq!(proxy.ref_count(), 1, "the binding holds one reference");

        // 引擎进程退出：代理路径失败关闭，但运行时没有被停止或改写。
        proxy.fail_closed();
        let during = supervisor.state("rt-rebuild").expect("record");
        assert_eq!(
            during.state,
            RuntimeState::Running,
            "a live runtime keeps its state while the engine rebuilds"
        );
        assert_eq!(
            during.proxy_port,
            Some(34567),
            "the original proxy port is preserved"
        );
        assert_eq!(proxy.ref_count(), 1, "the reference is kept for replay");
        assert!(
            proxy.detached.lock().expect("lock").is_empty(),
            "recovery must not tear the runtime down"
        );
        assert!(process_group_alive(pgid), "the kernel keeps running");

        // 失败关闭，而不是直连：同一引擎拒绝新的代理绑定。
        let other_request = StartProfile {
            profile: &other_profile,
            binary: binary.clone(),
            binary_sha256: digest.clone(),
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let error = runtime
            .block_on(other_request.start(&supervisor, "rt-second"))
            .expect_err("a failed engine must refuse a new proxied launch");
        assert_eq!(error.code(), ErrorCode::ProxyEngineNotReady);
        assert!(
            supervisor.state("rt-second").is_none(),
            "a refused launch creates no runtime record"
        );
        assert_eq!(
            proxy.attached.lock().expect("lock").len(),
            1,
            "a failed engine attaches no new binding"
        );

        // 有界重建成功：只重放仍持有的绑定，原内核继续在原端口运行。
        proxy.rebuild();
        assert_eq!(proxy.rebuild_count(), 1);
        assert_eq!(proxy.ref_count(), 1, "replay keeps the surviving binding");
        assert_eq!(
            proxy.attached.lock().expect("lock").len(),
            1,
            "a rebuild must not re-attach a live runtime"
        );
        let after = supervisor.state("rt-rebuild").expect("record");
        assert_eq!(after.state, RuntimeState::Running);
        assert_eq!(after.proxy_port, Some(34567));
        assert_eq!(after.pid, Some(pid));
        assert!(process_group_alive(pgid));
        assert!(process_belongs_to(pid, &binary, "rt-rebuild"));

        runtime
            .block_on(request.stop(&supervisor, "rt-rebuild"))
            .expect("stop");
        assert_eq!(
            proxy.detached.lock().expect("lock").as_slice(),
            ["rt-rebuild".to_owned()]
        );
        assert_eq!(proxy.ref_count(), 0, "stop releases the last reference");
    }

    // VER-RUNTIME-019 / VER-PROXY-022
    /// A runtime already in a terminal `failed` state is never revived by a
    /// repeated engine teardown: no detach, no restart, no new lifecycle event.
    #[cfg(unix)]
    #[test]
    fn engine_teardown_never_revives_an_already_failed_runtime() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let request = StartProfile {
            profile: &profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());
        runtime
            .block_on(request.start(&supervisor, "rt-terminal"))
            .expect("proxied launch");
        let failed = runtime
            .block_on(request.engine_teardown(&supervisor, "rt-terminal"))
            .expect("first teardown");
        assert_eq!(failed.state, RuntimeState::Failed);
        let events_after_failure = supervisor.events().len();

        let again = runtime
            .block_on(request.engine_teardown(&supervisor, "rt-terminal"))
            .expect("repeated teardown");
        assert_eq!(
            again.state,
            RuntimeState::Failed,
            "a terminal state is final"
        );
        assert_eq!(again.error_code, failed.error_code);
        assert_eq!(
            supervisor.events().len(),
            events_after_failure,
            "a repeated teardown must not emit a new lifecycle event"
        );
        assert_eq!(
            proxy.detached.lock().expect("lock").as_slice(),
            ["rt-terminal".to_owned()],
            "the binding is detached exactly once"
        );
        assert_eq!(
            supervisor.state("rt-terminal").expect("record").pid,
            None,
            "no process may be spawned by a terminal-state teardown"
        );
    }

    // VER-RUNTIME-019 / VER-PROXY-022
    /// Direct runtimes have no engine dependency: while a proxied runtime is torn
    /// down after engine failure, the direct kernel keeps running with no proxy
    /// argument, and the failed proxied runtime is not restarted as `direct`.
    #[cfg(unix)]
    #[test]
    fn a_direct_runtime_survives_the_engine_failure_that_fails_a_proxied_runtime() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (binary, digest) = fake_kernel(dir.path());
        let manifest = load_pinned_manifest().expect("manifest");
        let direct_profile = profile(None);
        let proxied_profile = profile(Some("proxy-1"));
        let proxy = RecordingProxy::default();
        let direct_request = StartProfile {
            profile: &direct_profile,
            binary: binary.clone(),
            binary_sha256: digest.clone(),
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: None,
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: false,
        };
        let proxied_request = StartProfile {
            profile: &proxied_profile,
            binary,
            binary_sha256: digest,
            manifest: &manifest,
            data_root: dir.path().to_path_buf(),
            sandbox_kind: "none".into(),
            sandbox: unsandboxed_server_gate(),
            proxy: Some(&proxy),
            stop_timeout: Duration::from_secs(2),
            restart: RestartPolicy::none(),
            persona_confirmed: true,
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let supervisor = RuntimeSupervisor::new(dir.path());

        let direct = runtime
            .block_on(direct_request.start(&supervisor, "rt-direct"))
            .expect("direct launch");
        assert_eq!(direct.snapshot.state, RuntimeState::Running);
        assert!(direct.snapshot.direct);
        assert!(
            !direct
                .launch
                .argv
                .iter()
                .any(|arg| arg.starts_with("--proxy-server"))
        );
        let direct_pgid = direct.snapshot.pgid.expect("pgid");

        let proxied = runtime
            .block_on(proxied_request.start(&supervisor, "rt-proxied"))
            .expect("proxied launch");
        assert_eq!(proxied.snapshot.state, RuntimeState::Running);
        assert!(!proxied.snapshot.direct);

        runtime
            .block_on(proxied_request.engine_teardown(&supervisor, "rt-proxied"))
            .expect("proxied teardown");

        let direct_snapshot = supervisor.state("rt-direct").expect("direct record");
        assert_eq!(
            direct_snapshot.state,
            RuntimeState::Running,
            "a direct runtime does not depend on the engine"
        );
        assert!(direct_snapshot.direct);
        assert!(
            process_group_alive(direct_pgid),
            "the direct kernel must keep running"
        );
        let proxied_snapshot = supervisor.state("rt-proxied").expect("proxied record");
        assert_eq!(proxied_snapshot.state, RuntimeState::Failed);
        assert!(
            !proxied_snapshot.direct,
            "an exhausted engine must not fall back to direct egress"
        );
        let proxied_kinds: Vec<String> = supervisor
            .events()
            .into_iter()
            .filter(|event| event.payload.runtime_id == "rt-proxied")
            .map(|event| event.kind)
            .collect();
        let failed_at = proxied_kinds
            .iter()
            .position(|kind| kind == "runtime.failed")
            .expect("failed event");
        assert!(
            proxied_kinds[failed_at + 1..]
                .iter()
                .all(|kind| kind != "runtime.running"),
            "the failed proxy runtime is never relaunched: {proxied_kinds:?}"
        );

        runtime
            .block_on(direct_request.stop(&supervisor, "rt-direct"))
            .expect("direct stop");
    }
}
