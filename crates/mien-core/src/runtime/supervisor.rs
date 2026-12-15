//! macOS 有头内核监督：状态机、独立进程组、事件、日志与对账。

use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::{Child, Command},
};

use crate::{
    domain::profile::{ProfileId, ProfileMode},
    error::{CoreError, ErrorCode},
    fingerprint::argv::{HEADLESS_ARG, ModeArgs},
};

use super::{
    admission::{AdmissionPermit, Backoff, DEFAULT_RESTART_DELAYS, RuntimeAdmission},
    logs::RuntimeLogs,
    probe::{
        self, process_alive, process_belongs_to, process_group_alive, process_group_has_live,
        signal_process_group,
    },
    sandbox::{self, SandboxAdmission, SandboxGate},
    starter::ProxyAttach,
    state::{self, Isolation, RuntimeState},
};

const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// 等内核打开 CDP 的预算。
///
/// 判据是 `PERF-002`（档案启动 p95 ≤45 秒，共享 runner 实测冷启动 22-27 秒）。内部预算
/// 比判据更严就会把合法的慢启动报成 `RUNTIME_CDP_TIMEOUT`：10 秒的旧值在共享 runner 上
/// 首次冷启动时真的没等到 DevToolsActivePort，内核还活着，启动被记成超时。
///
/// 取 45 秒与判据同值：CDP 等满 45 秒时启动早已越过 p95 预算，不必更严。内核退出仍由
/// `wait_for_cdp_while` 的存活检查即时判定，所以死掉的内核依然立刻失败，不会白等满这段
/// 预算。
const CDP_READY_TIMEOUT: Duration = Duration::from_secs(45);

/// Chromium flags every launch carries so host dialogs stay out of the way.
///
/// `--use-mock-keychain` is the only switch that actually stops the macOS
/// SecurityAgent prompt on this kernel: the fingerprint-chromium build is ad-hoc
/// signed with no Team ID, so any real `Chromium Safe Storage` access raises the
/// dialog and blocks startup. `--password-store=basic` alone is a no-op on macOS
/// (verified: removing the mock keychain stalled CDP until the prompt was
/// answered). The remaining two flags only drop the first-run and
/// default-browser dialogs; Mien owns the profile in the data directory, so
/// persisting the browser choice in the host store buys nothing.
pub const LAUNCHER_FLAGS: &[&str] = &[
    "--use-mock-keychain",
    "--password-store=basic",
    "--no-first-run",
    "--no-default-browser-check",
];

/// 组装交给内核的完整参数表。
///
/// 调用方（档案 argv、清单）只能追加与指纹相关的开关；钥匙串与密码库两项
/// 由这里独占决定，档案里出现的其它取值会被丢弃。宿主钥匙串一旦被访问会弹出
/// `SecurityAgent` 并卡住启动，所以这条路径不允许任何回退（REQ-RUNTIME-020）。
fn launcher_args(options: &RuntimeOptions, headless: bool) -> Vec<String> {
    // 调用方不得自行决定钥匙串行为：先剔除，再由 LAUNCHER_FLAGS 统一补回。
    let mut args: Vec<String> = options
        .launch_args
        .iter()
        .filter(|arg| {
            let owned_by_launcher = [
                "--user-data-dir=",
                "--remote-debugging-port=",
                "--remote-debugging-address=",
                "--use-mock-keychain",
                "--password-store=",
                // 下载落地区由 `RT-018` 钉在档案自己的目录里，调用方不得覆盖。
                "--download-directory=",
            ];
            !owned_by_launcher
                .iter()
                .any(|prefix| arg.starts_with(prefix))
        })
        .cloned()
        .collect();
    if headless && !args.iter().any(|arg| arg == HEADLESS_ARG) {
        args.push(HEADLESS_ARG.to_owned());
    }
    args.push(format!(
        "--user-data-dir={}",
        options.data_dir.join("chrome").display()
    ));
    args.push(format!("--mien-runtime-id={}", options.runtime_id));
    // `RT-018` 的默认落地区：每个档案自己的 `<data-root>/profiles/<id>/downloads`，
    // 不允许调用方用 `--download-directory` 把它指到共享目录。
    args.push(format!(
        "--download-directory={}",
        options.data_dir.join("downloads").display()
    ));
    for flag in LAUNCHER_FLAGS {
        if !args.iter().any(|arg| arg == flag) {
            args.push((*flag).to_owned());
        }
    }
    if options.automation_api {
        // 端口与地址成对出现：只给端口时内核会监听它自己的默认地址，
        // 而 `REQ-RUNTIME-013` 要求 CDP 只能在回环上被访问。
        args.push("--remote-debugging-port=0".into());
        args.push("--remote-debugging-address=127.0.0.1".into());
    }
    args
}

/// Host values the kernel may inherit, as fixed by `docs/SECURITY.md` §5.3.
///
/// The kernel never inherits the server environment: it receives only these
/// names when the server has them, a fixed `PATH`, and its runtime id. Windows
/// are addressed through `DISPLAY` plus the Xvfb auth cookie in `XAUTHORITY`;
/// dropping either leaves a container headful launch without an X server.
pub const CHILD_ENV_WHITELIST: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "TMPDIR",
    "DISPLAY",
    "XAUTHORITY",
    "LANG",
    "LC_ALL",
    "TZ",
];

/// Fixed child `PATH`; the supervisor's own `PATH` is never inherited.
pub const CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// Runtime id passed to the kernel; also embedded in argv for reconciliation.
pub const CHILD_RUNTIME_ID_ENV: &str = "MIEN_RUNTIME_ID";

/// Resolve the child environment from a lookup over the server environment.
///
/// Pure so the whitelist can be asserted without spawning a process.
fn child_environment(
    runtime_id: &str,
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(String, std::ffi::OsString)> {
    let mut environment: Vec<(String, std::ffi::OsString)> = CHILD_ENV_WHITELIST
        .iter()
        .filter_map(|name| lookup(name).map(|value| ((*name).to_owned(), value)))
        .collect();
    environment.push(("PATH".to_owned(), CHILD_PATH.into()));
    environment.push((CHILD_RUNTIME_ID_ENV.to_owned(), runtime_id.into()));
    environment
}
const START_GRACE: Duration = Duration::from_millis(100);
const MONITOR_INTERVAL: Duration = Duration::from_millis(50);
/// A run this long clears the crash ladder; anything shorter keeps counting.
const STABLE_RUN: Duration = Duration::from_secs(30);

fn spawn_failed(message: &str) -> CoreError {
    CoreError::validation(ErrorCode::RuntimeSpawnFailed, message)
}

/// Why a launch stopped before readiness, and what it left behind.
///
/// The caller must not guess the terminal state (SPEC REQ-RUNTIME-002): a
/// refusal with no kernel and no proxy binding goes straight to `failed`, a
/// spawned kernel is torn down through `stopping` first, and a kernel that
/// exited on its own before readiness settles `crashed`.
struct StartFailure {
    error: CoreError,
    /// A kernel process was created; teardown must run before the terminal state.
    kernel_spawned: bool,
    /// The kernel exited on its own before readiness: `crashed`, not `failed`.
    kernel_exited: bool,
}

impl StartFailure {
    fn pre_resource(error: CoreError) -> Self {
        Self {
            error,
            kernel_spawned: false,
            kernel_exited: false,
        }
    }

    fn after_spawn(error: CoreError, kernel_exited: bool) -> Self {
        Self {
            error,
            kernel_spawned: true,
            kernel_exited,
        }
    }
}

impl From<CoreError> for StartFailure {
    fn from(error: CoreError) -> Self {
        Self::pre_resource(error)
    }
}

/// 崩溃重启策略。默认关闭（SPEC REQ-RUNTIME-010：默认不自动重启）；启用时严格按
/// `1s,2s,4s` 三次上限，耗尽后进入 `failed`，不会无限重启。
#[derive(Debug, Clone)]
pub struct RestartPolicy {
    pub delays: Vec<Duration>,
    /// 稳定运行多久后清零阶梯。
    pub stable_after: Duration,
}

impl RestartPolicy {
    /// 不自动重启；崩溃直接写 `crashed`。
    #[must_use]
    pub fn none() -> Self {
        Self {
            delays: Vec::new(),
            stable_after: STABLE_RUN,
        }
    }

    /// 文档化的有界阶梯：`1s, 2s, 4s`，最多三次。
    #[must_use]
    pub fn bounded() -> Self {
        Self {
            delays: DEFAULT_RESTART_DELAYS.to_vec(),
            stable_after: STABLE_RUN,
        }
    }

    #[must_use]
    pub fn with_delays(delays: &[Duration], stable_after: Duration) -> Self {
        Self {
            delays: delays.to_vec(),
            stable_after,
        }
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.delays.is_empty()
    }
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self::none()
    }
}

/// 启动参数。`launch_args` 只作为参数数组传给内核，不经过 shell。
#[derive(Clone)]
pub struct RuntimeOptions {
    pub runtime_id: String,
    pub profile_id: ProfileId,
    pub binary: PathBuf,
    pub binary_sha256: String,
    pub manifest_sandbox_kind: String,
    /// 沙箱门禁：桌面端没有无沙箱例外，服务端由 `ALLOW_UNSANDBOXED` 与包含性探针决定。
    pub sandbox: SandboxGate,
    pub mode: ProfileMode,
    /// Kernel manifest `headless_chrome_ua_patch`; the only evidence `pseudo_headful` accepts.
    pub headless_chrome_ua_patch: bool,
    pub automation_api: bool,
    pub launch_args: Vec<String>,
    pub data_dir: PathBuf,
    pub direct: bool,
    pub proxy_ready: bool,
    pub proxy_port: Option<u16>,
    /// Write and verify `dns_over_https.mode=off` in the profile before spawn.
    pub doh_disabled: bool,
    /// Write and verify `webrtc.ip_handling_policy` in the profile before spawn.
    pub disable_non_proxied_udp: bool,
    pub stop_timeout: Duration,
    /// 崩溃后的重启策略；默认关闭，显式启用才重启。
    pub restart: RestartPolicy,
}

impl std::fmt::Debug for RuntimeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeOptions")
            .field("runtime_id", &self.runtime_id)
            .field("profile_id", &self.profile_id)
            .field("mode", &self.mode)
            .field("direct", &self.direct)
            .finish_non_exhaustive()
    }
}

impl RuntimeOptions {
    pub fn new(
        runtime_id: impl Into<String>,
        profile_id: ProfileId,
        binary: impl Into<PathBuf>,
        binary_sha256: impl Into<String>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            runtime_id: runtime_id.into(),
            profile_id,
            binary: binary.into(),
            binary_sha256: binary_sha256.into(),
            manifest_sandbox_kind: "seatbelt".into(),
            sandbox: SandboxGate::desktop(),
            mode: ProfileMode::Headful,
            headless_chrome_ua_patch: false,
            automation_api: false,
            launch_args: Vec::new(),
            data_dir: data_dir.into(),
            direct: false,
            proxy_ready: true,
            proxy_port: None,
            doh_disabled: false,
            disable_non_proxied_udp: false,
            stop_timeout: DEFAULT_STOP_TIMEOUT,
            restart: RestartPolicy::none(),
        }
    }
}

/// 与 events.schema.json 的 runtime payload 对齐；文本字段只放脱敏诊断。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeEventPayload {
    pub runtime_id: String,
    pub profile_id: String,
    pub state: RuntimeState,
    pub mode: ProfileMode,
    pub isolation: Isolation,
    pub direct: bool,
    pub reduced_assurance: bool,
    pub ua_scope: Option<String>,
    pub proxy_port: Option<u16>,
    pub exit_code: Option<i32>,
    pub error_code: Option<String>,
    pub detail: Option<String>,
}

/// 运行时事件信封。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeEvent {
    pub schema_version: String,
    pub id: String,
    pub sequence: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub ts: String,
    pub request_id: Option<String>,
    pub payload: RuntimeEventPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSnapshot {
    pub runtime_id: String,
    pub profile_id: String,
    pub state: RuntimeState,
    pub mode: ProfileMode,
    pub isolation: Isolation,
    pub direct: bool,
    pub reduced_assurance: bool,
    /// UA scope this launch may claim; `Some("chrome")` only for `pseudo_headful`.
    pub ua_scope: Option<String>,
    pub pid: Option<u32>,
    pub pgid: Option<i32>,
    pub cdp_port: Option<u16>,
    pub proxy_port: Option<u16>,
    pub exit_code: Option<i32>,
    pub error_code: Option<String>,
}

/// 转移的发起方。
///
/// 控制面路径（启动/停止请求）在同一个请求里自己把终态写回 `runtimes`，并负责
/// 删除代理资源与递减引用；监视循环、有界重启与引擎故障结算产生的终态没有请求
/// 在等，只能由订阅者落库。两者都必须出现在事件流里（`REQ-RUNTIME-002`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionSource {
    /// 请求处理路径；调用方自己写回终态行。
    ControlPlane,
    /// 监督器内部；终态行由订阅者写回。
    Monitor,
}

/// 一次被接受的状态转移。
///
/// `snapshot` 是转移后的完整快照（含退出码与本次隔离结论），`detail` 已经脱敏，
/// `ts` 与同一条 `runtime.<state>` 事件的时间戳相同。订阅者据此追加事件并在需要
/// 时写回 `runtimes`。
#[derive(Debug, Clone)]
pub struct RuntimeTransition {
    pub previous: RuntimeState,
    pub snapshot: RuntimeSnapshot,
    pub detail: Option<String>,
    pub ts: String,
    pub source: TransitionSource,
}

/// 状态转移订阅者。
///
/// `publish` 在监督器的工作线程上同步调用，可能持有该运行时的状态锁：实现必须
/// 快速返回、不得回调监督器，需要 I/O 时交给自己的消费者。没有订阅者时监督器
/// 照常工作（测试与桌面宿主直接构造它）。
pub trait RuntimeTransitionSink: Send + Sync {
    fn publish(&self, transition: &RuntimeTransition);
}

/// How a supervised process group came to rest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StopOutcome {
    /// `SIGKILL` was sent to the whole group after the graceful deadline.
    /// Callers must record this; a silent forced kill hides why the kernel died.
    pub forced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeMetadata {
    runtime_id: String,
    profile_id: String,
    binary: PathBuf,
    data_dir: PathBuf,
    mode: ProfileMode,
    isolation: Isolation,
    direct: bool,
    #[serde(default)]
    ua_scope: Option<String>,
    proxy_port: Option<u16>,
    pid: u32,
    pgid: i32,
    cdp_port: Option<u16>,
    state: RuntimeState,
}

pub(crate) struct RuntimeRecord {
    options: RuntimeOptions,
    logs: Arc<RuntimeLogs>,
    state: Mutex<RecordState>,
    child: Mutex<Option<Child>>,
    stop_requested: Mutex<bool>,
    /// Set by the engine-failure teardown: the process exit that follows is not a
    /// user stop, so the monitor must settle `failed`, never `stopped`.
    engine_failure: Mutex<bool>,
    /// Bounded crash ladder; empty means no auto restart.
    backoff: Mutex<Backoff>,
    /// Concurrency slot, held from admission until a terminal state.
    permit: Mutex<Option<AdmissionPermit>>,
    /// Mode arguments are replayed on every bounded restart.
    mode_args: ModeArgs,
    /// Start of the current process; a run past `stable_after` clears the ladder.
    started_at: Mutex<Option<Instant>>,
    /// 上次检查渲染进程的时间；`renderer_count` 要起 `ps`，不比 50ms 轮询便宜。
    last_window_check: Mutex<Option<Instant>>,
    /// 是否至少见过一次渲染进程；启动初期为 0 不代表用户关窗。
    saw_renderers: std::sync::atomic::AtomicBool,
    events: Arc<Mutex<Vec<RuntimeEvent>>>,
    /// 关闭闸门；与监督器共享，落下后不再拉起内核。
    shutting_down: Arc<AtomicBool>,
    /// 转移订阅者；`None` 时只保留进程内事件，不写库。
    sink: Option<Arc<dyn RuntimeTransitionSink>>,
}

#[derive(Debug, Clone)]
struct RecordState {
    state: RuntimeState,
    isolation: Isolation,
    pid: Option<u32>,
    pgid: Option<i32>,
    cdp_port: Option<u16>,
    exit_code: Option<i32>,
    error_code: Option<String>,
}

impl RuntimeRecord {
    fn new(
        options: RuntimeOptions,
        events: Arc<Mutex<Vec<RuntimeEvent>>>,
        mode_args: ModeArgs,
        shutting_down: Arc<AtomicBool>,
        sink: Option<Arc<dyn RuntimeTransitionSink>>,
    ) -> Result<Self, CoreError> {
        // 这里失败是数据目录不可写（磁盘满、inode 耗尽、权限），不是内核
        // spawn 失败。保持 `RUNTIME_SPAWN_FAILED` 以不改变契约，但把真正的
        // IO 原因带进消息——否则排查会被引向内核二进制。
        let logs = Arc::new(
            RuntimeLogs::new(options.data_dir.join("logs")).map_err(|error| {
                spawn_failed(&format!(
                    "runtime log directory under {} is not writable: {error}",
                    options.data_dir.display()
                ))
            })?,
        );
        let backoff = Backoff::with_delays(&options.restart.delays);
        Ok(Self {
            options,
            logs,
            state: Mutex::new(RecordState {
                state: RuntimeState::Stopped,
                isolation: Isolation::Unknown,
                pid: None,
                pgid: None,
                cdp_port: None,
                exit_code: None,
                error_code: None,
            }),
            child: Mutex::new(None),
            stop_requested: Mutex::new(false),
            engine_failure: Mutex::new(false),
            backoff: Mutex::new(backoff),
            permit: Mutex::new(None),
            mode_args,
            started_at: Mutex::new(None),
            last_window_check: Mutex::new(None),
            saw_renderers: std::sync::atomic::AtomicBool::new(false),
            events,
            shutting_down,
            sink,
        })
    }

    fn transition(
        &self,
        target: RuntimeState,
        error_code: Option<String>,
        detail: Option<String>,
        source: TransitionSource,
    ) -> Result<(), CoreError> {
        let mut state = self.state.lock().expect("runtime state lock");
        let previous = state.state;
        // Re-entering the same state is a no-op: `stop` and the crash monitor
        // both observe terminal transitions, and the state machine must emit
        // each lifecycle event exactly once.
        if previous == target {
            return Ok(());
        }
        if !state::valid_transition(previous, target) {
            return Err(CoreError::InvalidTransition);
        }
        state.state = target;
        if error_code.is_some() {
            state.error_code = error_code.clone();
        }
        // 发布发生在状态锁内：订阅者的通道发送不会回调监督器，而把入队与状态
        // 更新串行化保证观察者看到的转移顺序就是状态机的顺序。文件租约写入
        // 仍在锁外。
        let snapshot = self.snapshot_of(&state);
        let event = self.emit(&snapshot, error_code, detail);
        if let Some(sink) = &self.sink {
            sink.publish(&RuntimeTransition {
                previous,
                snapshot,
                detail: event.payload.detail.clone(),
                ts: event.ts.clone(),
                source,
            });
        }
        drop(state);
        self.persist_metadata();
        Ok(())
    }

    /// [`Self::transition`] for callers outside the supervisor module.
    pub(crate) fn transition_check(
        &self,
        target: RuntimeState,
        error_code: Option<String>,
        detail: Option<String>,
        source: TransitionSource,
    ) -> Result<(), CoreError> {
        self.transition(target, error_code, detail, source)
    }

    fn emit(
        &self,
        snapshot: &RuntimeSnapshot,
        error_code: Option<String>,
        detail: Option<String>,
    ) -> RuntimeEvent {
        let mut events = self.events.lock().expect("event lock");
        let sequence = events.len() as u64 + 1;
        let event = RuntimeEvent {
            schema_version: "1".into(),
            id: format!("{}-{sequence}", self.options.runtime_id),
            sequence,
            kind: snapshot.state.event_name().into(),
            ts: crate::storage::now_utc(),
            request_id: None,
            payload: RuntimeEventPayload {
                runtime_id: snapshot.runtime_id.clone(),
                profile_id: snapshot.profile_id.clone(),
                state: snapshot.state,
                mode: snapshot.mode,
                isolation: snapshot.isolation,
                direct: snapshot.direct,
                reduced_assurance: snapshot.reduced_assurance,
                ua_scope: snapshot.ua_scope.clone(),
                proxy_port: snapshot.proxy_port,
                exit_code: snapshot.exit_code,
                error_code: error_code.or_else(|| snapshot.error_code.clone()),
                detail: detail.map(|value| super::logs::redact(&value)),
            },
        };
        events.push(event.clone());
        event
    }

    pub(crate) fn snapshot(&self) -> RuntimeSnapshot {
        let state = self.state.lock().expect("runtime state lock");
        self.snapshot_of(&state)
    }

    /// Build a snapshot from an already-locked state.
    fn snapshot_of(&self, state: &RecordState) -> RuntimeSnapshot {
        RuntimeSnapshot {
            runtime_id: self.options.runtime_id.clone(),
            profile_id: self.options.profile_id.0.clone(),
            state: state.state,
            mode: self.options.mode,
            isolation: state.isolation,
            direct: self.options.direct,
            reduced_assurance: state::reduced_assurance(
                self.options.mode,
                self.options.direct,
                state.isolation,
            ),
            ua_scope: (self.options.mode == ProfileMode::PseudoHeadful)
                .then(|| "chrome".to_owned()),
            pid: state.pid,
            pgid: state.pgid,
            cdp_port: state.cdp_port,
            proxy_port: self.options.proxy_port,
            exit_code: state.exit_code,
            error_code: state.error_code.clone(),
        }
    }

    pub(crate) fn persist_metadata(&self) {
        let snapshot = self.snapshot();
        let (Some(pid), Some(pgid)) = (snapshot.pid, snapshot.pgid) else {
            return;
        };
        let metadata = RuntimeMetadata {
            runtime_id: snapshot.runtime_id,
            profile_id: snapshot.profile_id,
            binary: self.options.binary.clone(),
            data_dir: self.options.data_dir.clone(),
            mode: snapshot.mode,
            isolation: snapshot.isolation,
            direct: snapshot.direct,
            ua_scope: snapshot.ua_scope,
            proxy_port: snapshot.proxy_port,
            pid,
            pgid,
            cdp_port: snapshot.cdp_port,
            state: snapshot.state,
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&metadata) {
            let _ = std::fs::write(self.options.data_dir.join("runtime.json"), bytes);
        }
    }

    fn set_process(&self, child: Child, pid: u32) {
        let pgid = pid as i32;
        *self.child.lock().expect("child lock") = Some(child);
        let mut state = self.state.lock().expect("runtime state lock");
        state.pid = Some(pid);
        state.pgid = Some(pgid);
        drop(state);
        self.persist_metadata();
    }

    fn set_isolation(&self, isolation: Isolation) {
        self.state.lock().expect("runtime state lock").isolation = isolation;
    }

    fn set_cdp_port(&self, port: u16) {
        self.state.lock().expect("runtime state lock").cdp_port = Some(port);
        self.persist_metadata();
    }

    fn set_exit(&self, status: std::process::ExitStatus) {
        self.state.lock().expect("runtime state lock").exit_code = status.code();
    }

    /// Whether the last exit was the user closing the window.
    ///
    /// Chromium exits `0` when its windows are closed by the user, and non-zero
    /// (or by signal, `code() == None`) when it dies on its own. Restarting the
    /// first case would fight the user: they closed it, it is not a crash.
    /// 窗口检查按秒级节流：每 2 秒最多起一次 `ps`。
    fn window_check_due(&self) -> bool {
        const INTERVAL: Duration = Duration::from_millis(250);
        let mut last = self.last_window_check.lock().expect("window check lock");
        match *last {
            Some(at) if at.elapsed() < INTERVAL => false,
            _ => {
                *last = Some(Instant::now());
                true
            }
        }
    }

    fn note_renderers_seen(&self) {
        self.saw_renderers
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn saw_renderers(&self) -> bool {
        self.saw_renderers
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn exited_cleanly(&self) -> bool {
        self.state.lock().expect("runtime state lock").exit_code == Some(0)
    }

    /// Whether the kernel already exited, without losing the status.
    ///
    /// `try_wait` caches the exit status in the handle, so the teardown that
    /// follows can still record the exit code.
    fn kernel_exited(&self) -> bool {
        let mut child = self.child.lock().expect("child lock");
        child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
    }

    pub(crate) fn mark_stop_requested(&self) {
        *self.stop_requested.lock().expect("stop lock") = true;
    }

    fn stop_requested(&self) -> bool {
        *self.stop_requested.lock().expect("stop lock")
    }

    /// Marks that the shared engine rebuild window is exhausted. The monitor
    /// settles the kernel `failed` even though the kill looks like a user stop.
    pub(crate) fn mark_engine_failure(&self) {
        *self.engine_failure.lock().expect("engine failure lock") = true;
    }

    fn engine_failure_requested(&self) -> bool {
        *self.engine_failure.lock().expect("engine failure lock")
    }

    /// Settles an engine-failure teardown as `failed`; `false` when no engine
    /// failure was requested and the caller keeps its normal settlement.
    fn settle_engine_failure(&self) -> bool {
        if !self.engine_failure_requested() {
            return false;
        }
        // An exit observed before the teardown reached `stopping` must still
        // settle through it: `running -> failed` is not a valid transition and
        // silently dropping it would leave a phantom `running` row.
        if matches!(
            self.persistable_state(),
            RuntimeState::Starting | RuntimeState::Running | RuntimeState::Crashed
        ) {
            let _ = self.transition(
                RuntimeState::Stopping,
                None,
                None,
                TransitionSource::Monitor,
            );
        }
        let _ = self.transition(
            RuntimeState::Failed,
            Some(ErrorCode::ProxyEngineCrashed.as_str().to_owned()),
            Some("shared proxy engine rebuild window exhausted".into()),
            TransitionSource::Monitor,
        );
        self.release_permit();
        true
    }

    fn shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    fn clear_process(&self) {
        self.state.lock().expect("runtime state lock").pid = None;
        self.state.lock().expect("runtime state lock").pgid = None;
        let _ = std::fs::remove_file(self.options.data_dir.join("runtime.json"));
    }

    pub(crate) fn persistable_state(&self) -> RuntimeState {
        self.state.lock().expect("runtime state lock").state
    }

    /// Drops the admission slot; safe on any terminal path.
    pub(crate) fn release_permit(&self) {
        let _ = self.permit.lock().expect("permit lock").take();
    }

    /// Next restart delay, or `None` once the window is exhausted. A run longer
    /// than `stable_after` clears the ladder first (SPEC REQ-RUNTIME-010).
    fn next_restart_delay(&self) -> Option<Duration> {
        if !self.options.restart.is_enabled() {
            return None;
        }
        let stable_after = self.options.restart.stable_after;
        let mut backoff = self.backoff.lock().expect("backoff lock");
        if self
            .started_at
            .lock()
            .expect("started_at lock")
            .is_some_and(|started| started.elapsed() >= stable_after)
        {
            backoff.reset();
        }
        backoff.next_delay()
    }

    fn exhausted_detail(&self) -> String {
        format!(
            "kernel crashed {} times; restart window exhausted",
            self.backoff.lock().expect("backoff lock").max_attempts()
        )
    }

    fn crash_error_code(&self) -> &'static str {
        ErrorCode::RuntimeSpawnFailed.as_str()
    }

    /// Persist an externally supplied state (used by engine-failure teardown).
    pub(crate) fn persist_state(&self, state: RuntimeState) {
        self.state.lock().expect("runtime state lock").state = state;
        self.persist_metadata();
    }

    /// Spawn the kernel once more without touching the state machine.
    async fn respawn_once(&self) -> Result<(), CoreError> {
        *self.stop_requested.lock().expect("stop lock") = false;
        // 重启同样要先拿到沙箱结论：上一次启动成功不代表这次宿主仍可确认。
        let admission = sandbox::admit(
            &self.options.manifest_sandbox_kind,
            &self.options.sandbox,
            &self.options.runtime_id,
        )?;
        self.start_inner(&admission)
            .await
            .map_err(|failure| failure.error)
    }

    pub(crate) async fn stop_process(&self, timeout: Duration) -> Result<StopOutcome, CoreError> {
        let pgid = self.state.lock().expect("runtime state lock").pgid;
        let mut forced = false;
        if let Some(pgid) = pgid {
            signal_process_group(pgid, false);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let exited = {
                let mut child = self.child.lock().expect("child lock");
                match child.as_mut() {
                    Some(child) => match child.try_wait() {
                        Ok(Some(status)) => {
                            self.set_exit(status);
                            true
                        }
                        Ok(None) => false,
                        Err(_) => {
                            return Err(CoreError::validation(
                                ErrorCode::RuntimeStopFailed,
                                "kernel process state could not be read while stopping",
                            ));
                        }
                    },
                    None => true,
                }
            };
            if exited && !pgid.is_some_and(process_group_alive) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                forced = true;
                if let Some(pgid) = pgid {
                    signal_process_group(pgid, true);
                }
                let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                while tokio::time::Instant::now() < kill_deadline {
                    let gone = {
                        let mut child = self.child.lock().expect("child lock");
                        match child.as_mut() {
                            Some(child) => child.try_wait().ok().flatten().is_some(),
                            None => true,
                        }
                    };
                    if gone && !pgid.is_some_and(process_group_alive) {
                        break;
                    }
                    tokio::time::sleep(MONITOR_INTERVAL).await;
                }
                if pgid.is_some_and(process_group_alive) {
                    return Err(CoreError::validation(
                        ErrorCode::RuntimeStopFailed,
                        "kernel process group survived SIGKILL",
                    ));
                }
                break;
            }
            tokio::time::sleep(MONITOR_INTERVAL).await;
        }
        self.child.lock().expect("child lock").take();
        self.clear_process();
        Ok(StopOutcome { forced })
    }

    /// Spawn the kernel under an already-reached sandbox verdict.
    ///
    /// The verdict is an argument, not a re-derivation: SPEC REQ-RUNTIME-014
    /// requires it before any proxy resource exists, and the proxy inbound port
    /// is part of the kernel's argv. `unknown` never reaches this point.
    async fn start_inner(&self, admission: &SandboxAdmission) -> Result<(), StartFailure> {
        let options = &self.options;
        if !options.direct && !options.proxy_ready {
            return Err(StartFailure::pre_resource(CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "shared proxy engine is not ready",
            )));
        }
        let isolation = admission.isolation();
        if matches!(isolation, Isolation::Unknown) {
            return Err(StartFailure::pre_resource(CoreError::validation(
                ErrorCode::SandboxUnavailable,
                "the runtime has no sandbox verdict",
            )));
        }
        probe::verify_kernel(&options.binary, &options.binary_sha256)?;
        std::fs::create_dir_all(options.data_dir.join("chrome"))
            .map_err(|_| spawn_failed("kernel process could not be created"))?;
        // 目录可能由更早的版本建好而没有收紧模式，所以启动时再收一次。
        let downloads = options.data_dir.join("downloads");
        std::fs::create_dir_all(&downloads)
            .map_err(|_| spawn_failed("kernel process could not be created"))?;
        crate::storage::sqlite::restrict_downloads_dir(&downloads)
            .map_err(|_| spawn_failed("kernel process could not be created"))?;
        self.set_isolation(isolation);

        // REQ-FP-017: Chromium 148 has no DoH or IPv6 argv switch. DoH and
        // non-proxied UDP are profile preferences; write and verify them before
        // the network service can start, and refuse rather than claim a control
        // that is not observable.
        probe::enforce_network_prefs(
            &options.data_dir.join("chrome"),
            options.doh_disabled,
            options.disable_non_proxied_udp,
        )?;

        let mut command = Command::new(&options.binary);
        let args = launcher_args(options, self.mode_args.headless);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 最后一道防线：记录被异常丢弃时，直接子进程不会变成孤儿。
            // 它只覆盖直接子进程；进程组由 `stop_process` 与关闭遍历负责。
            .kill_on_drop(true)
            .env_clear();
        for (name, value) in child_environment(&options.runtime_id, |key| std::env::var_os(key)) {
            command.env(name, value);
        }
        isolate_process(&mut command);
        let mut child = command
            .spawn()
            .map_err(|_| spawn_failed("kernel process could not be created"))?;
        let pid = child
            .id()
            .ok_or_else(|| spawn_failed("kernel process could not be created"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        self.set_process(child, pid);
        if let Some(stdout) = stdout {
            spawn_log_pump(stdout, self.logs.clone(), "stdout");
        }
        if let Some(stderr) = stderr {
            spawn_log_pump(stderr, self.logs.clone(), "stderr");
        }

        if options.automation_api {
            // 内核在等待期间退出时立刻失败：调用方眼见的内核已经死了，等满预算只是
            // 把崩溃报成「超时」，并让调用方白等整段预算。
            match probe::wait_for_cdp_while(
                &options.data_dir.join("chrome"),
                CDP_READY_TIMEOUT,
                || !self.kernel_exited(),
            )
            .await
            {
                Ok(port) => self.set_cdp_port(port),
                // A kernel that died while we waited for CDP never reached
                // readiness: that is a crash, not a launch failure.
                Err(error) => {
                    return Err(StartFailure::after_spawn(error, self.kernel_exited()));
                }
            }
        } else {
            tokio::time::sleep(START_GRACE).await;
            if !process_alive(pid) {
                return Err(StartFailure::after_spawn(
                    spawn_failed("kernel process could not be created"),
                    self.kernel_exited(),
                ));
            }
        }
        // PRD-FR-023 / REQ-FP-017: the start probe must see the network-control
        // arguments in the running process. A missing argument or an unreadable
        // command line is a refusal, not a disclosure: an unenforced control may
        // never be recorded as a declared limitation and launched anyway.
        if let Err(error) =
            require_network_probe(probe::probe_network_controls(pid, &options.launch_args))
        {
            let _ = self.stop_process(Duration::from_secs(2)).await;
            return Err(StartFailure::after_spawn(error, false));
        }
        #[cfg(target_os = "linux")]
        {
            // An admitted `enforced` verdict is the host-level promise; the
            // running tree is the confirmation. A tree that does not show the
            // sandbox is a refusal, never a downgrade to `unsandboxed`.
            if matches!(isolation, Isolation::Enforced) {
                match probe::require_linux_isolation(pid).await {
                    Ok(isolation) => self.set_isolation(isolation),
                    Err(error) => {
                        let _ = self.stop_process(Duration::from_secs(2)).await;
                        return Err(StartFailure::after_spawn(error, false));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Turn a start probe into a refusal when any required control is not visible.
fn require_network_probe(outcome: probe::NetworkProbe) -> Result<(), CoreError> {
    match outcome {
        probe::NetworkProbe::Verified => Ok(()),
        probe::NetworkProbe::Missing(missing) => Err(CoreError::validation(
            ErrorCode::KernelUnsupported,
            format!(
                "network controls are missing from the running kernel: {}",
                missing.join(", ")
            ),
        )),
        probe::NetworkProbe::Unreadable => Err(CoreError::validation(
            ErrorCode::KernelUnsupported,
            "the running kernel's network controls could not be verified",
        )),
    }
}

/// 运行时监督器；一个档案最多一个非终态实例。
pub struct RuntimeSupervisor {
    records: Mutex<HashMap<String, Arc<RuntimeRecord>>>,
    events: Arc<Mutex<Vec<RuntimeEvent>>>,
    root: PathBuf,
    /// 并发准入闸门；默认 `max_concurrent_runtimes = 10`。
    admission: Arc<RuntimeAdmission>,
    /// 关闭闸门；与全部记录共享，落下后拒绝新启动。
    shutting_down: Arc<AtomicBool>,
    /// 转移订阅者；`None` 时监督器不接触存储（测试与桌面宿主）。
    sink: Option<Arc<dyn RuntimeTransitionSink>>,
}

impl RuntimeSupervisor {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            records: Mutex::new(HashMap::new()),
            events: Arc::new(Mutex::new(Vec::new())),
            root: root.into(),
            admission: RuntimeAdmission::default_limit(),
            shutting_down: Arc::new(AtomicBool::new(false)),
            sink: None,
        }
    }

    /// 使用显式并发上限（测试与受限宿主）。
    #[must_use]
    pub fn with_admission(mut self, admission: Arc<RuntimeAdmission>) -> Self {
        self.admission = admission;
        self
    }

    /// 订阅每次被接受的状态转移。
    ///
    /// 订阅者同步执行，必须快速返回；控制面宿主用它把转移写回 `runtimes` 并
    /// 追加事件（`REQ-RUNTIME-002`）。
    #[must_use]
    pub fn with_sink(mut self, sink: Arc<dyn RuntimeTransitionSink>) -> Self {
        self.sink = Some(sink);
        self
    }

    #[must_use]
    pub fn admission(&self) -> &Arc<RuntimeAdmission> {
        &self.admission
    }

    pub fn events(&self) -> Vec<RuntimeEvent> {
        self.events.lock().expect("event lock").clone()
    }

    pub(crate) fn record(&self, runtime_id: &str) -> Option<Arc<RuntimeRecord>> {
        self.records
            .lock()
            .expect("records lock")
            .get(runtime_id)
            .cloned()
    }

    pub fn state(&self, runtime_id: &str) -> Option<RuntimeSnapshot> {
        self.records
            .lock()
            .expect("records lock")
            .get(runtime_id)
            .map(|record| record.snapshot())
    }

    /// 活动记录快照（`starting`/`running`/`stopping`），按 runtime id 排序。
    ///
    /// 控制面优雅关闭用它枚举要停止的行；只读访问器，不改变状态机，也不
    /// 复制任何停止逻辑。
    pub fn active_runtimes(&self) -> Vec<RuntimeSnapshot> {
        let mut snapshots: Vec<RuntimeSnapshot> = self
            .records
            .lock()
            .expect("records lock")
            .values()
            .map(|record| record.snapshot())
            .filter(|snapshot| !snapshot.state.is_terminal())
            .collect();
        snapshots.sort_by(|left, right| left.runtime_id.cmp(&right.runtime_id));
        snapshots
    }

    /// 落下关闭闸门：拒绝新启动，并让等待重启的记录不再拉起内核。
    ///
    /// 必须在 [`Self::stop`] 之前调用，且要早于 HTTP 排空：排空期间仍可能有
    /// keep-alive 连接送达启动请求，闸门是它们唯一的拒绝点。
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    pub fn logs_tail(&self, runtime_id: &str, limit: usize) -> Result<Vec<String>, CoreError> {
        self.records
            .lock()
            .expect("records lock")
            .get(runtime_id)
            .map(|record| record.logs.tail(limit))
            .ok_or(CoreError::NotFound)
    }

    /// 启动内核；运行模式由清单能力决定，不做静默降级。
    ///
    /// `pseudo_headful` 要求 `RuntimeOptions::headless_chrome_ua_patch`，缺失时返回
    /// `RUNTIME_MODE_UNSUPPORTED`，且不会创建运行时记录或进程。超出并发上限时返回
    /// `RUNTIME_CONFLICT`，同样不创建记录、进程或代理绑定。
    pub async fn start(&self, options: RuntimeOptions) -> Result<RuntimeSnapshot, CoreError> {
        // 关闭闸门先于一切：不得在退出途中拉起新内核，也不得创建记录。
        if self.is_shutting_down() {
            return Err(CoreError::RuntimeConflict);
        }
        // REQ-RUNTIME-014：沙箱结论先于运行时记录、准入槽位、代理资源与子进程。
        // 在 `StartProfile` 之后仍然再判一次，是为了让绕过启动用例的调用方同样
        // 拿不到内核：没有结论就没有 spawn。
        // 模式与清单能力是输入错误，先于环境结论：沙箱未确认时也不能把
        // `RUNTIME_MODE_UNSUPPORTED` 遮蔽成 `SANDBOX_UNAVAILABLE`。
        let mode_args = ModeArgs::resolve(options.mode, options.headless_chrome_ua_patch)?;
        let admission = sandbox::admit(
            &options.manifest_sandbox_kind,
            &options.sandbox,
            &options.runtime_id,
        )?;
        let runtime_id = options.runtime_id.clone();
        let record = Arc::new(RuntimeRecord::new(
            options,
            self.events.clone(),
            mode_args,
            self.shutting_down.clone(),
            self.sink.clone(),
        )?);
        {
            let mut records = self.records.lock().expect("records lock");
            if let Some(existing) = records.get(&record.options.runtime_id) {
                if !existing.snapshot().state.is_terminal() {
                    return Ok(existing.snapshot());
                }
            }
            let permit = self.admission.try_admit(&runtime_id)?;
            *record.permit.lock().expect("permit lock") = Some(permit);
            records.insert(record.options.runtime_id.clone(), record.clone());
        }
        record.transition(
            RuntimeState::Starting,
            None,
            None,
            TransitionSource::ControlPlane,
        )?;
        match record.start_inner(&admission).await {
            Ok(()) => {
                *record.started_at.lock().expect("started_at lock") = Some(Instant::now());
                record.transition(
                    RuntimeState::Running,
                    None,
                    None,
                    TransitionSource::ControlPlane,
                )?;
                spawn_monitor_record(record.clone());
                Ok(record.snapshot())
            }
            Err(failure) => {
                // A concurrent stop already owns the terminal state: the late
                // start result must not overwrite `stopped` with a failure.
                if record.persistable_state() == RuntimeState::Starting {
                    let error_code = failure.error.code_str().to_owned();
                    let detail = failure.error.to_string();
                    // Pre-resource: no kernel process and no proxy binding, so
                    // there is nothing to tear down and `failed` is written
                    // directly. A resource means `stopping` first; a kernel that
                    // exited on its own before readiness is a crash, not a
                    // launch failure (SPEC REQ-RUNTIME-002).
                    if !failure.kernel_spawned && record.options.proxy_port.is_none() {
                        let _ = record.transition(
                            RuntimeState::Failed,
                            Some(error_code),
                            Some(detail),
                            TransitionSource::ControlPlane,
                        );
                    } else {
                        let _ = record.transition(
                            RuntimeState::Stopping,
                            Some(error_code.clone()),
                            None,
                            TransitionSource::ControlPlane,
                        );
                        let _ = record.stop_process(record.options.stop_timeout).await;
                        let target = if failure.kernel_exited {
                            RuntimeState::Crashed
                        } else {
                            RuntimeState::Failed
                        };
                        let _ = record.transition(
                            target,
                            Some(error_code),
                            Some(detail),
                            TransitionSource::ControlPlane,
                        );
                    }
                    record.release_permit();
                }
                Err(failure.error)
            }
        }
    }

    pub async fn stop(&self, runtime_id: &str) -> Result<RuntimeSnapshot, CoreError> {
        self.stop_with_outcome(runtime_id)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    /// [`Self::stop`] plus how the process group came to rest.
    ///
    /// The caller needs `forced` for the audit trail: a timeout that ended in
    /// `SIGKILL` must not look like a cooperative exit.
    ///
    /// # Errors
    /// Unknown runtime, an illegal transition, or a group that is still alive
    /// after the bounded kill grace.
    pub async fn stop_with_outcome(
        &self,
        runtime_id: &str,
    ) -> Result<(RuntimeSnapshot, StopOutcome), CoreError> {
        let record = self
            .records
            .lock()
            .expect("records lock")
            .get(runtime_id)
            .cloned()
            .ok_or(CoreError::NotFound)?;
        let state = record.persistable_state();
        if state == RuntimeState::Stopped {
            return Ok((record.snapshot(), StopOutcome::default()));
        }
        // `crashed`/`failed` also settle through `stopping` (SPEC transition table).
        let target = match state {
            RuntimeState::Crashed | RuntimeState::Failed => RuntimeState::Stopped,
            _ => RuntimeState::Stopping,
        };
        settle_stop(&record, target, || {
            record.stop_process(record.options.stop_timeout)
        })
        .await
    }

    /// Tear down a runtime whose shared engine rebuild window is exhausted
    /// (REQ-RUNTIME-019 / REQ-PROXY-022).
    ///
    /// Runs in three phases so the state machine reaches `stopping` before the
    /// proxy resources are dropped and only writes `failed` after the process
    /// group is confirmed gone. `detach` releases the runtime's proxy binding
    /// before the kernel dies; pass `None` when the caller already released it.
    ///
    /// # Errors
    /// Unknown runtime, or the teardown could not confirm that the kernel exited.
    pub async fn engine_teardown(
        &self,
        runtime_id: &str,
        detach: Option<&dyn ProxyAttach>,
        stop_timeout: Duration,
    ) -> Result<RuntimeSnapshot, CoreError> {
        let record = self.record(runtime_id).ok_or(CoreError::NotFound)?;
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
        if let Some(detach) = detach {
            let _ = detach.detach(runtime_id);
        }
        record.stop_process(stop_timeout).await?;
        record.transition_check(
            RuntimeState::Failed,
            Some(ErrorCode::ProxyEngineCrashed.as_str().to_owned()),
            Some("shared proxy engine rebuild window exhausted".into()),
            TransitionSource::ControlPlane,
        )?;
        record.release_permit();
        Ok(record.snapshot())
    }

    /// 测试和故障处理使用：不标记用户停止，因此监督器发出 crashed。
    pub fn force_kill(&self, runtime_id: &str) -> Result<(), CoreError> {
        let record = self
            .records
            .lock()
            .expect("records lock")
            .get(runtime_id)
            .cloned()
            .ok_or(CoreError::NotFound)?;
        let pgid = record
            .state
            .lock()
            .expect("runtime state lock")
            .pgid
            .ok_or(CoreError::NotFound)?;
        signal_process_group(pgid, true);
        Ok(())
    }

    /// 控制面重启对账：只终止命令行可安全归属的残留进程。
    /// 两遍：第一遍终止可归属进程组；第二遍让「同一进程组被另一行终止」的重复行
    /// 也落定，避免永久 `stopping` 与重复 `profile_id`。
    pub async fn reconcile(&self) -> Result<Vec<RuntimeSnapshot>, CoreError> {
        let mut outcomes = Vec::with_capacity(self.reconcile_entries()?.len());
        let mut pending = Vec::new();
        for (directory, metadata) in self.reconcile_entries()? {
            let snapshot = self.reconcile_entry(metadata).await;
            if snapshot.state == RuntimeState::Stopping {
                pending.push((directory, snapshot));
                continue;
            }
            let _ = std::fs::remove_file(directory.join("runtime.json"));
            outcomes.push(snapshot);
        }
        for (directory, snapshot) in pending {
            let pgid = snapshot.pgid.unwrap_or_default();
            let still_live = process_group_alive(pgid) && process_group_has_live(pgid);
            if still_live {
                outcomes.push(snapshot);
                continue;
            }
            let _ = std::fs::remove_file(directory.join("runtime.json"));
            outcomes.push(RuntimeSnapshot {
                state: RuntimeState::Crashed,
                pid: None,
                pgid: None,
                ..snapshot
            });
        }
        Ok(outcomes)
    }

    /// 深度优先扫描数据根下的 `runtime.json`；档案目录可以嵌在 `profiles/` 下。
    fn reconcile_entries(&self) -> Result<Vec<(PathBuf, RuntimeMetadata)>, CoreError> {
        let mut found = Vec::new();
        let mut pending = vec![self.root.clone()];
        while let Some(directory) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                if path.file_name().is_none_or(|name| name != "runtime.json") {
                    continue;
                }
                let Some(parent) = path.parent() else {
                    continue;
                };
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let Ok(metadata) = serde_json::from_slice::<RuntimeMetadata>(&bytes) else {
                    continue;
                };
                found.push((parent.to_path_buf(), metadata));
            }
        }
        Ok(found)
    }

    /// 单个残留行：只有命令行可归属才终止。仍存活且不可归属时保留行、端口与绑定。
    async fn reconcile_entry(&self, metadata: RuntimeMetadata) -> RuntimeSnapshot {
        if !metadata.state.is_terminal() {
            let mut attributable = false;
            let deadline = tokio::time::Instant::now() + DEFAULT_STOP_TIMEOUT;
            loop {
                if process_alive(metadata.pid)
                    && process_belongs_to(metadata.pid, &metadata.binary, &metadata.runtime_id)
                {
                    if !attributable {
                        attributable = true;
                        signal_process_group(metadata.pgid, false);
                    }
                    if !process_group_has_live(metadata.pgid) {
                        break;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        signal_process_group(metadata.pgid, true);
                    }
                } else if attributable && !process_group_alive(metadata.pgid) {
                    break;
                }
                if tokio::time::Instant::now() >= deadline + Duration::from_secs(2) {
                    break;
                }
                tokio::time::sleep(MONITOR_INTERVAL).await;
            }
            // Only a *live* member blocks settlement; unreaped zombies do not.
            if process_group_alive(metadata.pgid) && process_group_has_live(metadata.pgid) {
                return reconciled_snapshot(metadata, RuntimeState::Stopping);
            }
        }
        // 终态行不该被对账改写。正常停止会删掉 `runtime.json`，所以走到这里
        // 说明文件是异常残留；原先记下的 `stopped`/`failed` 才是真实结论。
        // 非终态行（`starting`/`stopping` 中断行，或内核已退出、不能安全接管的
        // `running` 行）按 REQ-RUNTIME-012 经 `stopping` 执行同一 teardown 后
        // 写 `stopped`；`crashed` 只属于监控器实时看到的意外退出（REQ-RUNTIME-010）。
        let settled = if metadata.state.is_terminal() {
            metadata.state
        } else {
            RuntimeState::Stopped
        };
        reconciled_snapshot(metadata, settled)
    }
}

/// 停止流程的结算点：写 `stopping`、执行 teardown、再写 `stopped`。
///
/// 终态与 pid/pgid 清理只在 teardown 成功后发生。teardown 失败时错误原样返回，
/// 记录保持 `stopping` 并保留进程标识，资源因此仍可归属，后续重试可以接着收尾
/// （SPEC REQ-RUNTIME-010：teardown 失败时保持 `stopping`，不得在资源仍存在时
/// 写 `crashed`）。
async fn settle_stop<F, Fut, T>(
    record: &RuntimeRecord,
    target: RuntimeState,
    teardown: F,
) -> Result<(RuntimeSnapshot, T), CoreError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, CoreError>>,
{
    // Recorded before the transition so the monitor observes a user stop.
    record.mark_stop_requested();
    record.transition(target, None, None, TransitionSource::ControlPlane)?;
    let outcome = teardown().await?;
    // 真实 teardown 自己会清；这里再清一次，保证注入的 teardown 不会把
    // pid/pgid 留在已 `stopped` 的记录上（`clear_process` 幂等）。
    record.clear_process();
    record.transition(
        RuntimeState::Stopped,
        None,
        None,
        TransitionSource::ControlPlane,
    )?;
    record.release_permit();
    Ok((record.snapshot(), outcome))
}

/// 对账结果快照：内核已退出时清空 pid/pgid，归属不明时保留原 pid。
fn reconciled_snapshot(metadata: RuntimeMetadata, state: RuntimeState) -> RuntimeSnapshot {
    let settled = state != RuntimeState::Stopping;
    RuntimeSnapshot {
        reduced_assurance: state::reduced_assurance(
            metadata.mode,
            metadata.direct,
            metadata.isolation,
        ),
        runtime_id: metadata.runtime_id,
        profile_id: metadata.profile_id,
        state,
        mode: metadata.mode,
        isolation: metadata.isolation,
        direct: metadata.direct,
        ua_scope: metadata.ua_scope,
        pid: (!settled).then_some(metadata.pid),
        pgid: (!settled).then_some(metadata.pgid),
        cdp_port: metadata.cdp_port,
        proxy_port: metadata.proxy_port,
        exit_code: None,
        error_code: None,
    }
}

/// 崩溃后的有界重启：等待给定阶梯间隔后重拉内核；每次失败继续消耗阶梯，
/// 窗口耗尽才写 `failed`。阶梯的消耗点集中在 [`RuntimeRecord::next_restart_delay`]，
/// 因此 `runtime.crashed` 仍是一次转移一条事件。
async fn respawn(record: Arc<RuntimeRecord>, delay: Duration) {
    tokio::time::sleep(delay).await;
    // 关闭闸门落下后不再拉起任何内核：`crashed` 已是终态，记录保持真实结论。
    if record.shutting_down() {
        return;
    }
    // A user stop during the wait wins and never restarts.
    if record.persistable_state() != RuntimeState::Crashed {
        return;
    }
    let _ = record.transition(
        RuntimeState::Starting,
        None,
        None,
        TransitionSource::Monitor,
    );
    match record.respawn_once().await {
        Ok(()) => {
            *record.started_at.lock().expect("started_at lock") = Some(Instant::now());
            let _ = record.transition(RuntimeState::Running, None, None, TransitionSource::Monitor);
            spawn_monitor_record(record);
        }
        Err(error) => {
            let code = error.code_str().to_owned();
            let _ = record.transition(
                RuntimeState::Stopping,
                Some(code.clone()),
                Some(error.to_string()),
                TransitionSource::Monitor,
            );
            let _ = record.stop_process(record.options.stop_timeout).await;
            match record.next_restart_delay() {
                Some(next) => {
                    let _ = record.transition(
                        RuntimeState::Crashed,
                        Some(code),
                        Some(format!("restarting in {next:?}")),
                        TransitionSource::Monitor,
                    );
                    Box::pin(respawn(record, next)).await;
                }
                None => {
                    let _ = record.transition(
                        RuntimeState::Failed,
                        Some(code),
                        Some(record.exhausted_detail()),
                        TransitionSource::Monitor,
                    );
                    record.release_permit();
                }
            }
        }
    }
}

/// Monitor one record; the task outlives the caller.
fn spawn_monitor_record(record: Arc<RuntimeRecord>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(MONITOR_INTERVAL).await;
            let status = {
                let mut child = record.child.lock().expect("child lock");
                match child.as_mut() {
                    Some(child) => child.try_wait().ok().flatten(),
                    None => return,
                }
            };
            let Some(status) = status else {
                // macOS 上关闭最后一个窗口不会结束主进程：渲染进程全部退出，
                // 主进程留在 Dock 里。把它当作"用户关掉了窗口"，主动结束运行时，
                // 否则档案会永远停在 `running`（REQ-RUNTIME-021）。
                //
                // `renderer_count` 要读 `ps`，比 `try_wait` 贵得多，所以按秒级
                // 节流；刚启动的前几秒渲染进程可能还没起来，用 `seen_renderers`
                // 保证只在观察到过渲染进程之后才把"0 个"当成关窗。
                if record.persistable_state() == RuntimeState::Running
                    && record.window_check_due()
                    && !record.engine_failure_requested()
                {
                    let pgid = record.state.lock().expect("runtime state lock").pgid;
                    if let Some(group) = pgid {
                        if probe::renderer_count(group) > 0 {
                            record.note_renderers_seen();
                        } else if record.saw_renderers() {
                            let _ = record.transition(
                                RuntimeState::Stopping,
                                None,
                                Some("the last window was closed".into()),
                                TransitionSource::Monitor,
                            );
                            let _ = record.stop_process(record.options.stop_timeout).await;
                            let _ = record.transition(
                                RuntimeState::Stopped,
                                None,
                                None,
                                TransitionSource::Monitor,
                            );
                            record.release_permit();
                            return;
                        }
                    }
                }
                continue;
            };
            record.set_exit(status);
            record.child.lock().expect("child lock").take();
            record.clear_process();
            match record.persistable_state() {
                RuntimeState::Starting | RuntimeState::Running => {
                    if record.settle_engine_failure() {
                        return;
                    }
                    let _ = record.transition(
                        RuntimeState::Stopping,
                        None,
                        Some("kernel exited".into()),
                        TransitionSource::Monitor,
                    );
                    // A clean exit means the user closed the window; a crash
                    // means the kernel died on its own. Restarting the former
                    // reopens a window the user just dismissed.
                    if record.stop_requested() || record.exited_cleanly() {
                        let _ = record.transition(
                            RuntimeState::Stopped,
                            None,
                            None,
                            TransitionSource::Monitor,
                        );
                        record.release_permit();
                        return;
                    }
                    // Default policy is no auto restart: a crash stays `crashed`.
                    if !record.options.restart.is_enabled() {
                        let _ = record.transition(
                            RuntimeState::Crashed,
                            None,
                            None,
                            TransitionSource::Monitor,
                        );
                        record.release_permit();
                        return;
                    }
                    match record.next_restart_delay() {
                        Some(delay) => {
                            let _ = record.transition(
                                RuntimeState::Crashed,
                                Some(record.crash_error_code().to_owned()),
                                Some(format!("restarting in {delay:?}")),
                                TransitionSource::Monitor,
                            );
                            tokio::spawn(respawn(record.clone(), delay));
                        }
                        // Exhausted: `stopping -> failed` right after this exit's
                        // teardown; `crashed` alone would be a dead end.
                        None => {
                            let _ = record.transition(
                                RuntimeState::Failed,
                                Some(record.crash_error_code().to_owned()),
                                Some(record.exhausted_detail()),
                                TransitionSource::Monitor,
                            );
                            record.release_permit();
                        }
                    }
                    return;
                }
                RuntimeState::Stopping => {
                    if record.settle_engine_failure() {
                        return;
                    }
                    let target = if record.stop_requested() || record.exited_cleanly() {
                        RuntimeState::Stopped
                    } else {
                        RuntimeState::Crashed
                    };
                    let _ = record.transition(target, None, None, TransitionSource::Monitor);
                    record.release_permit();
                }
                _ => {}
            }
            return;
        }
    });
}

fn spawn_log_pump<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    logs: Arc<RuntimeLogs>,
    stream: &'static str,
) {
    // 每行交给 `RuntimeLogs::record`：它脱敏、写 JSON Lines，并按 8 MiB / 1 个
    // `runtime.jsonl.1` 轮转（`RuntimeLogs::new` 的默认值）。上限属于文件而不是
    // 进程流，因为重启后的新进程继续写同一个档案日志。
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            logs.record(stream, &line);
        }
    });
}

#[cfg(unix)]
fn isolate_process(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.as_std_mut().process_group(0);
}
#[cfg(not(unix))]
fn isolate_process(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // PRD-FR-032
    /// 钥匙串必须被彻底隔离：任何一次启动都不得接触宿主登录钥匙串。
    ///
    /// 锁的是"不得回退"：把 `--use-mock-keychain` 换成真实钥匙串、或让它被
    /// 档案 argv 覆盖，都必须在这里红。
    #[test]
    fn every_launch_blocks_the_host_keychain() {
        let mut options = RuntimeOptions::new(
            "rt-lock",
            ProfileId::new(),
            "/tmp/kernel",
            "unused",
            "/tmp/rt-lock",
        );
        // 档案 argv 试图覆盖成真实钥匙串：必须被拒绝，而不是被原样透传。
        options.launch_args = vec!["--password-store=keychain".to_owned()];

        let args = launcher_args(&options, false);

        assert!(
            args.iter().any(|arg| arg == "--use-mock-keychain"),
            "a launch without --use-mock-keychain may prompt the host keychain: {args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--password-store=basic"),
            "the password store must be basic, never the host keychain: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "--password-store=keychain"),
            "a caller must not be able to select the real keychain: {args:?}"
        );
        assert_eq!(
            args.iter()
                .filter(|arg| *arg == "--use-mock-keychain")
                .count(),
            1,
            "the keychain flag must not be duplicated: {args:?}"
        );
    }

    // VER-RUNTIME-013
    /// CDP 必须显式绑定回环，且调用方不能把它指到别处。
    ///
    /// 只给端口时内核会用自己编译进去的默认地址；那个默认值今天是回环，
    /// 明天不保证——契约要求的是我们写下来的那个值。
    #[test]
    fn automation_binds_cdp_to_loopback_explicitly() {
        let mut options = RuntimeOptions::new(
            "rt-cdp",
            ProfileId::new(),
            "/tmp/kernel",
            "unused",
            "/tmp/rt-cdp",
        );
        options.automation_api = true;
        // 档案 argv 试图把调试端口暴露到全网：必须被剔除。
        options.launch_args = vec!["--remote-debugging-address=0.0.0.0".to_owned()];

        let args = launcher_args(&options, false);

        assert!(
            args.iter()
                .any(|arg| arg == "--remote-debugging-address=127.0.0.1"),
            "CDP must be pinned to loopback: {args:?}"
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--remote-debugging-address=0.0.0.0"),
            "a caller must not expose CDP beyond loopback: {args:?}"
        );
        assert_eq!(
            args.iter()
                .filter(|arg| arg.starts_with("--remote-debugging-address="))
                .count(),
            1,
            "the address flag must appear exactly once: {args:?}"
        );
    }

    // VER-RUNTIME-013
    /// 未开启自动化时不得出现任何调试端口。
    #[test]
    fn a_launch_without_automation_has_no_debug_port() {
        let options = RuntimeOptions::new(
            "rt-nocdp",
            ProfileId::new(),
            "/tmp/kernel",
            "unused",
            "/tmp/rt-nocdp",
        );

        let args = launcher_args(&options, false);

        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("--remote-debugging-")),
            "no debugging flags without automation: {args:?}"
        );
    }

    /// `RT-018`: 下载必须落到档案自己的目录，且调用方不能把它指走。
    #[test]
    fn every_launch_pins_the_download_directory_to_the_profile() {
        let mut options = RuntimeOptions::new(
            "rt-downloads",
            ProfileId::new(),
            "/tmp/kernel",
            "unused",
            "/data/profiles/01ABC",
        );
        // 档案 argv 试图把下载指到共享目录：必须被剔除。
        options.launch_args = vec!["--download-directory=/tmp/shared".to_owned()];

        let args = launcher_args(&options, false);

        assert!(
            args.iter()
                .any(|arg| arg == "--download-directory=/data/profiles/01ABC/downloads"),
            "each launch must pin downloads to its own profile: {args:?}"
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--download-directory=/tmp/shared"),
            "a caller must not redirect downloads to a shared directory: {args:?}"
        );
        assert_eq!(
            args.iter()
                .filter(|arg| arg.starts_with("--download-directory="))
                .count(),
            1,
            "the download flag must not be duplicated: {args:?}"
        );
    }

    // PRD-FR-037
    #[test]
    fn event_payload_marks_non_headful_as_reduced() {
        assert!(state::reduced_assurance(
            ProfileMode::Headless,
            false,
            Isolation::Enforced
        ));
    }

    // PRD-FR-068
    #[tokio::test]
    async fn pseudo_headful_without_the_ua_patch_is_rejected_before_spawn() {
        let root = std::env::temp_dir().join(format!("mien-runtime-{}", std::process::id()));
        let supervisor = RuntimeSupervisor::new(&root);
        let mut options = RuntimeOptions::new("r", ProfileId::new(), "/bin/true", "00", &root);
        options.mode = ProfileMode::PseudoHeadful;
        let error = supervisor.start(options).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::RuntimeModeUnsupported);
        assert!(
            supervisor.state("r").is_none(),
            "a refused mode must not create a runtime record"
        );
        assert_eq!(supervisor.admission().active(), 0, "no slot on refusal");
        let _ = std::fs::remove_dir_all(root);
    }

    /// REQ-FP-017: a probe that cannot see the control refuses the launch.
    #[test]
    fn a_missing_or_unreadable_network_probe_refuses_the_launch() {
        let missing = require_network_probe(probe::NetworkProbe::Missing(vec![
            "--proxy-server=http://127.0.0.1:9".to_owned(),
        ]))
        .unwrap_err();
        assert_eq!(missing.code(), ErrorCode::KernelUnsupported);
        assert!(missing.to_string().contains("missing"));

        let unreadable = require_network_probe(probe::NetworkProbe::Unreadable).unwrap_err();
        assert_eq!(unreadable.code(), ErrorCode::KernelUnsupported);
        assert!(unreadable.to_string().contains("could not be verified"));

        assert!(require_network_probe(probe::NetworkProbe::Verified).is_ok());
    }

    /// The refusal is wired to the real command-line probe, not only to a
    /// synthetic enum value.
    #[cfg(unix)]
    #[test]
    fn a_real_process_without_the_proxy_argument_is_refused() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "while :; do sleep 1; done"])
            .spawn()
            .expect("spawn shell");
        let outcome = probe::probe_network_controls(
            child.id(),
            &["--proxy-server=http://127.0.0.1:9".to_owned()],
        );
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            matches!(&outcome, probe::NetworkProbe::Missing(_)),
            "the probe must see the absent proxy argument: {outcome:?}"
        );
        assert_eq!(
            require_network_probe(outcome).unwrap_err().code(),
            ErrorCode::KernelUnsupported
        );
    }

    #[test]
    fn child_environment_is_limited_to_the_documented_whitelist() {
        let environment = child_environment("rt-test", |key| match key {
            "DISPLAY" => Some(":99".into()),
            "XAUTHORITY" => Some("/tmp/mien-Xauthority".into()),
            // Secrets and configuration never reach the kernel.
            "MIEN_MASTER_KEY" | "MIEN_BIND" | "MIEN_PUBLIC_URL" => Some("leak".into()),
            _ => None,
        });
        let names: Vec<&str> = environment.iter().map(|(name, _)| name.as_str()).collect();
        assert!(names.contains(&"DISPLAY"));
        assert!(names.contains(&"XAUTHORITY"));
        assert!(names.contains(&CHILD_RUNTIME_ID_ENV));
        assert!(!names.contains(&"MIEN_MASTER_KEY"));
        assert!(!names.contains(&"MIEN_BIND"));
        assert!(!names.contains(&"MIEN_PUBLIC_URL"));
        let path = environment
            .iter()
            .find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.clone())
            .expect("PATH is always fixed");
        assert_eq!(path, std::ffi::OsString::from(CHILD_PATH));
        assert_eq!(
            environment
                .iter()
                .find(|(name, _)| name == CHILD_RUNTIME_ID_ENV)
                .map(|(_, value)| value.clone()),
            Some(std::ffi::OsString::from("rt-test"))
        );
    }

    /// 带“已记录进程”的记录：pid/pgid 非空，但没有真实子进程，teardown 由调用方注入。
    fn record_with_retained_process(
        root: &Path,
        events: Arc<Mutex<Vec<RuntimeEvent>>>,
    ) -> Arc<RuntimeRecord> {
        let data_dir = root.join("rt-settle");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let mut options = RuntimeOptions::new(
            "rt-settle",
            ProfileId::new(),
            "/bin/true",
            "unused",
            &data_dir,
        );
        // An engine-recovery teardown must keep the port lease while it cannot
        // confirm the process group is gone (REQ-RUNTIME-019).
        options.proxy_port = Some(34567);
        let record = Arc::new(
            RuntimeRecord::new(
                options,
                events,
                ModeArgs::resolve(ProfileMode::Headful, false).expect("mode args"),
                Arc::new(AtomicBool::new(false)),
                None,
            )
            .expect("record"),
        );
        {
            let mut state = record.state.lock().expect("runtime state lock");
            state.state = RuntimeState::Running;
            state.pid = Some(4242);
            state.pgid = Some(4242);
        }
        record
    }

    // VER-RUNTIME-010
    /// teardown 失败：保持 `stopping`，不写终态，pid/pgid 保留。
    #[tokio::test]
    async fn a_failing_teardown_keeps_the_record_stopping() {
        let dir = tempfile::tempdir().expect("tempdir");
        let events = Arc::new(Mutex::new(Vec::new()));
        let record = record_with_retained_process(dir.path(), events.clone());

        let error = settle_stop(&record, RuntimeState::Stopping, || async {
            Err::<(), CoreError>(CoreError::validation(
                ErrorCode::RuntimeStopFailed,
                "kernel process group survived SIGKILL",
            ))
        })
        .await
        .expect_err("a failing teardown must propagate");

        assert_eq!(error.code(), ErrorCode::RuntimeStopFailed);
        assert_eq!(record.persistable_state(), RuntimeState::Stopping);
        let snapshot = record.snapshot();
        assert_eq!(snapshot.pid, Some(4242), "resources must stay attributable");
        assert_eq!(
            snapshot.pgid,
            Some(4242),
            "resources must stay attributable"
        );
        assert_eq!(
            snapshot.proxy_port,
            Some(34567),
            "an unfinished cleanup keeps the port lease"
        );
        let kinds: Vec<_> = events
            .lock()
            .expect("event lock")
            .iter()
            .map(|event| event.kind.clone())
            .collect();
        assert_eq!(
            kinds,
            ["runtime.stopping"],
            "no terminal state may be written"
        );
        // 持久化的运行时元数据也必须停在 `stopping`：控制面重启后对账读的是它，
        // 提前写成终态会让仍有进程的运行时看起来已经收尾。
        let persisted: serde_json::Value = serde_json::from_slice(
            &std::fs::read(record.options.data_dir.join("runtime.json"))
                .expect("a retained process must keep its metadata lease"),
        )
        .expect("metadata is JSON");
        assert_eq!(persisted["state"], "stopping", "{persisted}");
        assert_eq!(persisted["pid"], 4242, "{persisted}");
        assert_eq!(persisted["pgid"], 4242, "{persisted}");
    }

    // VER-RUNTIME-018
    /// 运行时事件只携带本次启动的隔离结论。`last_known_isolation` 是档案侧的
    /// 历史值，运行时记录没有第二份历史可读；事件里的 `reduced_assurance`
    /// 也必须从同一结论推导。
    #[test]
    fn runtime_events_report_the_run_isolation() {
        for (isolation, reduced) in [(Isolation::Unsandboxed, true), (Isolation::Enforced, false)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let events = Arc::new(Mutex::new(Vec::new()));
            let record = record_with_retained_process(dir.path(), events.clone());
            record.set_isolation(isolation);
            record
                .transition_check(
                    RuntimeState::Stopping,
                    None,
                    None,
                    TransitionSource::Monitor,
                )
                .expect("stopping");
            record
                .transition_check(RuntimeState::Stopped, None, None, TransitionSource::Monitor)
                .expect("stopped");

            assert_eq!(
                record.snapshot().isolation,
                isolation,
                "the runtime uses this run's isolation"
            );
            let events = events.lock().expect("event lock");
            assert!(!events.is_empty(), "a transition must emit an event");
            for event in events.iter() {
                assert_eq!(
                    event.payload.isolation, isolation,
                    "event {} must carry this run's isolation",
                    event.kind
                );
                assert_eq!(
                    event.payload.reduced_assurance, reduced,
                    "event {} must derive reduced_assurance from the run isolation",
                    event.kind
                );
            }
        }
    }

    // VER-PROXY-022
    /// 引擎失败后监视器先把进程退出结算为 `stopping`，再写 `failed`；
    /// `running -> failed` 不是合法转移，不能因此留下幻影 `running`。
    #[test]
    fn an_engine_failure_settles_through_stopping_to_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let events = Arc::new(Mutex::new(Vec::new()));
        let record = record_with_retained_process(dir.path(), events.clone());
        record.mark_engine_failure();

        assert!(record.settle_engine_failure());
        let snapshot = record.snapshot();
        assert_eq!(snapshot.state, RuntimeState::Failed);
        assert_eq!(
            snapshot.error_code.as_deref(),
            Some(ErrorCode::ProxyEngineCrashed.as_str())
        );
        let kinds: Vec<_> = events
            .lock()
            .expect("event lock")
            .iter()
            .map(|event| event.kind.clone())
            .collect();
        assert_eq!(
            kinds,
            ["runtime.stopping", "runtime.failed"],
            "failure must pass through stopping"
        );
    }

    // VER-RUNTIME-010
    /// teardown 成功：落 `stopped` 并清掉 pid/pgid，证明 seam 不是单向门。
    #[tokio::test]
    async fn a_successful_teardown_settles_stopped_and_clears_the_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let events = Arc::new(Mutex::new(Vec::new()));
        let record = record_with_retained_process(dir.path(), events.clone());

        let (snapshot, ()) = settle_stop(&record, RuntimeState::Stopping, || async { Ok(()) })
            .await
            .expect("teardown succeeds");

        assert_eq!(snapshot.state, RuntimeState::Stopped);
        assert_eq!(snapshot.pid, None);
        assert_eq!(snapshot.pgid, None);
        assert_eq!(record.persistable_state(), RuntimeState::Stopped);
        assert!(
            !record.options.data_dir.join("runtime.json").exists(),
            "a settled record must not leave a process lease"
        );
        let kinds: Vec<_> = events
            .lock()
            .expect("event lock")
            .iter()
            .map(|event| event.kind.clone())
            .collect();
        assert_eq!(kinds, ["runtime.stopping", "runtime.stopped"]);
    }
}
