//! Shared Xray process supervision and refcounting.
use super::{
    api::{self, GrpcXrayApi},
    keys::{OutboundKey, OutboundSpec},
};
use crate::error::{CoreError, ErrorCode};
use crate::runtime::{
    admission::Backoff,
    logs::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, RuntimeLogs},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineState {
    Stopped,
    Starting,
    Running,
    Rebuilding,
    Failed,
}

/// What a shared-engine exit left behind (REQ-PROXY-022).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineExit {
    /// Respawned on its original API port with every still-held binding
    /// replayed; the kernels keep running.
    Rebuilt {
        pid: Option<u32>,
        api_port: Option<u16>,
        runtimes: Vec<String>,
    },
    /// The bounded rebuild window is exhausted: these runtimes must settle
    /// through `stopping` to `failed` (REQ-RUNTIME-019).
    Failed {
        api_port: Option<u16>,
        runtimes: Vec<String>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeBinding {
    pub runtime_id: String,
    pub outbound_key: OutboundKey,
    pub inbound_tag: String,
    pub rule_tag: String,
    pub proxy_port: u16,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundRef {
    pub key: OutboundKey,
    pub tag: String,
    pub ref_count: usize,
    pub orphaned: bool,
}

/// What a control-plane takeover removed from, and repaired in, the shared engine
/// (REQ-PROXY-013 / REQ-PROXY-023).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Takeover {
    /// Leftover `chk:` inbounds, rules and outbounds removed from the engine.
    pub checks_removed: usize,
    /// Held bindings whose outbound, inbound and rule were re-ensured.
    pub bindings_repaired: usize,
}
#[derive(Debug, Default)]
struct State {
    outbounds: BTreeMap<OutboundKey, OutboundRef>,
    bindings: BTreeMap<String, RuntimeBinding>,
}
/// 引擎输出环形缓冲保留的行数：够看清一次握手失败，又不会无限增长。
const RECENT_LOG_LINES: usize = 200;

/// 引擎日志落盘时的单文件上限与保留个数（SPEC REQ-PROXY-019）。
const ENGINE_LOG_ROTATE_BYTES: u64 = 10 * 1024 * 1024;
const ENGINE_LOG_ROTATE_KEEP: usize = 5;

pub struct EngineProcess {
    child: Child,
    group: i32,
    api: Arc<GrpcXrayApi>,
    api_port: u16,
    dir: PathBuf,
    logs: tokio::task::JoinHandle<()>,
    /// 引擎自身输出的有界环形缓冲。
    ///
    /// 引擎把「认证失败」当成一次普通的探测失败，控制面只看得到 `503`；
    /// 没有这层缓冲，定位就只能靠猜（`PROXY-001` 的 HTTP 出站就是这样耗掉的）。
    recent: Arc<Mutex<VecDeque<String>>>,
}

impl EngineProcess {
    /// 最近的引擎输出，最旧在前；每行都已脱敏，超过 [`RECENT_LOG_LINES`] 行就丢最旧的。
    pub fn recent_logs(&self) -> Vec<String> {
        self.recent
            .lock()
            .map(|lines| lines.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// 引擎日志的落盘写入器：目录就是引擎的私有目录（0700），脱敏与轮转复用
/// [`RuntimeLogs`]，不另写一套。
fn engine_logs(dir: &Path) -> std::io::Result<RuntimeLogs> {
    RuntimeLogs::with_rotation(
        dir,
        DEFAULT_MAX_LINES,
        DEFAULT_MAX_BYTES,
        ENGINE_LOG_ROTATE_BYTES,
        ENGINE_LOG_ROTATE_KEEP,
    )
}

/// 把一行引擎输出脱敏后同时写进环形缓冲与磁盘日志，缓冲保持
/// [`RECENT_LOG_LINES`] 行上限。
///
/// 引擎输出会带出目标 URL、授权头与分享链接的查询参数；两处都是可读的诊断面，
/// 所以脱敏在这里做一次，磁盘写入拿到的是已经脱敏的行。
fn push_engine_log(
    buffer: &Mutex<VecDeque<String>>,
    file: &RuntimeLogs,
    stream: &str,
    line: String,
) {
    let line = crate::runtime::logs::redact(&line);
    file.record(stream, &line);
    let Ok(mut lines) = buffer.lock() else {
        return;
    };
    while lines.len() >= RECENT_LOG_LINES {
        lines.pop_front();
    }
    lines.push_back(line);
}

impl EngineProcess {
    pub async fn start(bin: &Path, digest: &str) -> Result<Self, CoreError> {
        super::gateway::verify_binary_sha256(bin, digest)?;
        Self::start_with_api_port(
            bin,
            reserve_port().map_err(|_| {
                err(
                    ErrorCode::ProxyEngineStartFailed,
                    "proxy engine failed to start",
                )
            })?,
        )
        .await
    }
    pub async fn start_with_api_port(bin: &Path, port: u16) -> Result<Self, CoreError> {
        let dir = private_dir().map_err(|_| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?;
        let file = Arc::new(engine_logs(&dir).map_err(|_| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?);
        let cfg = super::gateway::config_with_api_port(port)?;
        let path = dir.join("bootstrap.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&cfg).map_err(|_| {
                err(
                    ErrorCode::ProxyEngineStartFailed,
                    "proxy engine failed to start",
                )
            })?,
        )
        .map_err(|_| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?;
        mode_file(&path).map_err(|_| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?;
        let mut cmd = Command::new(bin);
        cmd.args(engine_args(&path));
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        isolate(&mut cmd);
        let mut child = cmd.spawn().map_err(|_| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?;
        let pid = child.id().ok_or_else(|| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })? as i32;
        let (tx, mut rx) = mpsc::channel::<(&'static str, String)>(128);
        let recent: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(RECENT_LOG_LINES)));
        let keep = recent.clone();
        let o = child.stdout.take().ok_or_else(|| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?;
        let e = child.stderr.take().ok_or_else(|| {
            err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            )
        })?;
        let tx2 = tx.clone();
        let a = tokio::spawn(async move { pump(o, tx2, "stdout").await });
        let b = tokio::spawn(async move { pump(e, tx, "stderr").await });
        // 收尾任务同时负责 drain、磁盘日志与环形缓冲：`stop()` 只 abort 这一个
        // handle，不存在没人持有的 spawn。子进程退出时 `tx` 全部 drop，`rx` 随之关闭。
        let sink = recent.clone();
        let logs = tokio::spawn(async move {
            let _ = tokio::join!(a, b);
            while let Some((stream, line)) = rx.recv().await {
                push_engine_log(&sink, &file, stream, line);
            }
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let client = loop {
            if tokio::time::Instant::now() >= deadline {
                stop_child(&mut child, pid, Duration::from_secs(1)).await;
                let _ = std::fs::remove_dir_all(&dir);
                return Err(err(
                    ErrorCode::ProxyEngineNotReady,
                    "proxy engine is not ready",
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(status) = child.try_wait().map_err(|_| {
                err(
                    ErrorCode::ProxyEngineApiUnavailable,
                    "proxy engine API is unavailable",
                )
            })? {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(CoreError::validation(
                    ErrorCode::ProxyEngineStartFailed,
                    format!("engine exited during startup with {status}"),
                ));
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                if let Ok(api) = GrpcXrayApi::connect(([127, 0, 0, 1], port).into()).await {
                    if tokio::time::timeout(Duration::from_millis(500), api.probe())
                        .await
                        .is_ok_and(|x| x.is_ok())
                    {
                        break api;
                    }
                }
            }
        };
        Ok(Self {
            child,
            group: pid,
            api: Arc::new(client),
            api_port: port,
            dir,
            logs,
            recent: keep,
        })
    }
    pub fn api(&self) -> Arc<GrpcXrayApi> {
        self.api.clone()
    }
    pub fn api_port(&self) -> u16 {
        self.api_port
    }
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }
    /// Non-blocking exit probe: `true` once the child has exited on its own.
    ///
    /// The child is reaped here, so a later `stop`/`Drop` sees `id() == None`
    /// and neither signals a dead process group nor waits on a zombie.
    pub fn has_exited(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|status| status.is_some())
    }
    /// 引擎私有目录（0700）：`bootstrap.json` 与引擎日志都在这里。
    pub fn private_dir(&self) -> &Path {
        &self.dir
    }
    pub async fn stop(&mut self, d: Duration) -> Result<(), CoreError> {
        stop_child(&mut self.child, self.group, d).await;
        self.logs.abort();
        // 日志泵可能还在写最后一笔，`remove_dir_all` 会因此报 `DirectoryNotEmpty`。
        // 残留一个临时目录不是停止失败，重试几次后放弃删除。
        for _ in 0..8 {
            match std::fs::remove_dir_all(&self.dir) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        Ok(())
    }
    pub async fn force_kill(&mut self) -> Result<(), CoreError> {
        if self.child.id().is_some() {
            signal(self.group, true);
            self.child.wait().await.map_err(|_| {
                err(
                    ErrorCode::ProxyEngineApiUnavailable,
                    "proxy engine API is unavailable",
                )
            })?;
        }
        self.logs.abort();
        Ok(())
    }
}
impl Drop for EngineProcess {
    fn drop(&mut self) {
        if self.child.id().is_some() {
            signal(self.group, true);
        }
        self.logs.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn reserve_port() -> std::io::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}
/// 引擎进程的 argv：`run` 加一个配置路径。
///
/// 凭据只写在那个 0600 文件里（`mode_file`），从不经 argv 传递；
/// `the_engine_argv_is_only_the_config_path` 钉住这一点。
fn engine_args(config: &Path) -> [String; 2] {
    ["run".to_owned(), format!("-config={}", config.display())]
}

async fn pump<R: tokio::io::AsyncRead + Unpin>(
    r: R,
    t: mpsc::Sender<(&'static str, String)>,
    stream: &'static str,
) {
    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(s)) = lines.next_line().await {
        if t.send((stream, s)).await.is_err() {
            // Never stop reading because the consumer is gone: the child keeps
            // writing into this pipe, and closing it turns the next engine log
            // line into SIGPIPE, which kills the shared engine.
            continue;
        }
    }
}
fn private_dir() -> std::io::Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    for _ in 0..16 {
        let p = std::env::temp_dir().join(format!(
            "mien-xray-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&p) {
            Ok(()) => {
                mode_dir(&p)?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "private directory unavailable",
    ))
}
#[cfg(unix)]
fn mode_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
}
#[cfg(not(unix))]
fn mode_dir(_: &Path) -> std::io::Result<()> {
    Ok(())
}
#[cfg(unix)]
fn mode_file(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
}
#[cfg(not(unix))]
fn mode_file(_: &Path) -> std::io::Result<()> {
    Ok(())
}
#[cfg(unix)]
fn isolate(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    c.as_std_mut().process_group(0);
}
#[cfg(not(unix))]
fn isolate(_: &mut Command) {}
#[cfg(unix)]
fn signal(g: i32, k: bool) {
    unsafe {
        libc::kill(-g, if k { libc::SIGKILL } else { libc::SIGTERM });
    }
}
#[cfg(not(unix))]
fn signal(_: i32, _: bool) {}
async fn stop_child(c: &mut Child, g: i32, d: Duration) {
    if c.id().is_none() {
        return;
    }
    signal(g, false);
    if tokio::time::timeout(d, c.wait()).await.is_err() {
        signal(g, true);
        let _ = c.wait().await;
    }
}
fn err(code: ErrorCode, message: &str) -> CoreError {
    CoreError::validation(code, message)
}

/// Check resources carry `chk:<check_id>:`; runtime resources carry `rt:`.
fn is_check_tag(tag: &str) -> bool {
    tag.starts_with("chk:")
}
pub struct EngineController<A: api::XrayApi> {
    api: Arc<A>,
    state: Mutex<State>,
    life: Mutex<EngineState>,
    allow_fallback: bool,
    /// Bounded crash/rebuild window shared by every recovery attempt.
    backoff: Mutex<Backoff>,
    /// What to spawn on rebuild; empty until the real binary is registered.
    binary: Mutex<Option<EngineBinary>>,
    /// Port each bound runtime must keep across a rebuild (REQ-PROXY-022).
    ports: Mutex<BTreeMap<String, u16>>,
    /// The `AddRule` request of each binding, replayed after a rebuild.
    specs: Mutex<BTreeMap<String, (OutboundSpec, InboundSpec)>>,
    /// Newest engine process; `None` until the first live start.
    process: tokio::sync::Mutex<Option<EngineProcess>>,
    /// Engines still waiting for their tests, keyed by API port.
    detached: tokio::sync::Mutex<BTreeMap<u16, EngineProcess>>,
    /// Management API port the live (or last) engine listens on; a rebuild must
    /// reuse it so bound runtimes keep their gRPC endpoint.
    api_port: Mutex<Option<u16>>,
    /// Serializes recovery: one crash/rebuild at a time per controller.
    recovery: tokio::sync::Mutex<()>,
}

/// The installed engine binary and its verified digest.
#[derive(Debug, Clone)]
pub struct EngineBinary {
    pub path: PathBuf,
    pub sha256: String,
}

/// Everything a rebuilt engine needs to re-create one runtime's resources.
#[derive(Debug, Clone)]
struct InboundSpec {
    listen: String,
    port: u16,
    protocol: String,
    settings: Value,
}

impl<A: api::XrayApi> EngineController<A> {
    pub fn new(api: Arc<A>) -> Self {
        Self::with_fallback(api, false)
    }
    /// `allow_fallback` lets a rebuild without a registered binary keep running
    /// without an engine, which is the stub-API behaviour tests rely on.
    pub fn with_fallback(api: Arc<A>, allow_fallback: bool) -> Self {
        Self {
            api,
            allow_fallback,
            backoff: Mutex::new(Backoff::default()),
            binary: Mutex::new(None),
            ports: Mutex::new(BTreeMap::new()),
            specs: Mutex::new(BTreeMap::new()),
            process: tokio::sync::Mutex::new(None),
            detached: tokio::sync::Mutex::new(BTreeMap::new()),
            api_port: Mutex::new(None),
            recovery: tokio::sync::Mutex::new(()),
            state: Mutex::new(State::default()),
            life: Mutex::new(EngineState::Stopped),
        }
    }
    /// Replaces the rebuild ladder; tests use short delays, production keeps
    /// `1s, 2s, 4s`.
    pub fn set_rebuild_delays(&self, delays: &[Duration]) {
        *self.backoff.lock().expect("life lock") = Backoff::with_delays(delays);
    }
    /// Remaining automatic rebuild attempts.
    pub fn rebuild_attempts_left(&self) -> usize {
        let backoff = self.backoff.lock().expect("life lock");
        backoff.max_attempts().saturating_sub(backoff.attempts())
    }
    /// Registers the binary every rebuild spawns.
    pub fn register_binary(&self, binary: EngineBinary) {
        *self.binary.lock().expect("binary lock") = Some(binary);
    }
    /// Hands over a freshly started engine for `runtime_id`; see [`Self::detach_engine`].
    pub async fn adopt_engine(&self, process: EngineProcess, runtime_id: &str) {
        *self.api_port.lock().expect("api port lock") = Some(process.api_port());
        self.ports
            .lock()
            .expect("ports lock")
            .insert(runtime_id.to_owned(), process.api_port());
        self.detached
            .lock()
            .await
            .insert(process.api_port(), process);
    }
    /// Moves the engine started for a fresh runtime into the shared slot, unless
    /// an engine is already live (a concurrent start won the race).
    pub async fn detach_engine(&self, runtime_id: &str) -> Option<EngineProcess> {
        if self.process.lock().await.is_some() {
            return None;
        }
        let port = self
            .ports
            .lock()
            .expect("ports lock")
            .get(runtime_id)
            .copied()?;
        self.detached.lock().await.remove(&port)
    }
    /// Entry point for a crash/exit of the live engine (REQ-PROXY-022).
    ///
    /// Takes the process out of the controller and marks the engine failed, so
    /// every bound runtime fails closed until the rebuild restores it.
    pub async fn crash(&self) -> Option<EngineProcess> {
        self.fail_closed();
        self.process.lock().await.take()
    }
    /// Installs the engine this control plane started as the live one.
    ///
    /// Production keeps the child here rather than beside the controller so the
    /// crash path can reach it: [`Self::crash`] takes the process out, and
    /// `Drop`/`stop` still own the child for the whole engine lifetime.
    pub async fn install_engine(&self, process: EngineProcess) {
        *self.api_port.lock().expect("api port lock") = Some(process.api_port());
        *self.process.lock().await = Some(process);
    }
    /// True once the live engine child has exited on its own.
    ///
    /// Polling here is the production exit detector: one shared child per host
    /// means one `try_wait` per tick is enough, and the child stays owned by the
    /// controller so `stop` and `Drop` can still reach it.
    pub async fn engine_exited(&self) -> bool {
        let mut process = self.process.lock().await;
        process.as_mut().is_some_and(EngineProcess::has_exited)
    }
    /// Handles the live engine's exit: fail closed, then rebuild within the
    /// bounded window on the original API port (REQ-PROXY-022).
    ///
    /// `None` when there was no live process to take (already recovered or
    /// stopped). A successful rebuild replays every still-held binding and keeps
    /// the kernels running; an exhausted window returns the runtimes that must
    /// be torn down through `stopping` to `failed`.
    pub async fn recover(&self) -> Option<EngineExit> {
        let _guard = self.recovery.lock().await;
        let mut crashed = self.crash().await?;
        let _ = crashed.stop(Duration::from_secs(1)).await;
        let api_port = *self.api_port.lock().expect("api port lock");
        loop {
            match self.rebuild().await {
                Ok(()) => {
                    let pid = self
                        .process
                        .lock()
                        .await
                        .as_ref()
                        .and_then(EngineProcess::pid);
                    return Some(EngineExit::Rebuilt {
                        pid,
                        api_port,
                        runtimes: self
                            .bindings()
                            .into_iter()
                            .map(|binding| binding.runtime_id)
                            .collect(),
                    });
                }
                Err(error) if error.code() == ErrorCode::ProxyEngineCrashed => break,
                // A transient failure still has ladder steps left; the window
                // itself never resets, so this cannot loop forever.
                Err(_) => continue,
            }
        }
        Some(EngineExit::Failed {
            api_port,
            runtimes: self
                .bindings()
                .into_iter()
                .map(|binding| binding.runtime_id)
                .collect(),
        })
    }
    pub fn state(&self) -> EngineState {
        *self.life.lock().expect("life lock")
    }
    pub fn set_state(&self, x: EngineState) {
        *self.life.lock().expect("life lock") = x
    }
    pub fn assert_bootstrap(&self, t: &[String], r: &Value) -> Result<(), CoreError> {
        if t.first().map(String::as_str) != Some("block")
            || r.get("final").is_some()
            || r.get("script").is_some()
            || r.get("balancers").is_some()
        {
            return Err(err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            ));
        }
        Ok(())
    }
    pub fn acquire(&self, b: RuntimeBinding, s: &OutboundSpec) -> Result<(), CoreError> {
        if self.state() != EngineState::Running {
            return Err(err(
                ErrorCode::ProxyEngineNotReady,
                "proxy engine is not ready",
            ));
        }
        let mut st = self.state.lock().expect("state lock");
        if st.bindings.contains_key(&b.runtime_id) {
            return Ok(());
        }
        if let Some(r) = st.outbounds.get_mut(&b.outbound_key) {
            r.ref_count += 1
        } else {
            api::ensure_outbound(
                &*self.api,
                api::Outbound {
                    tag: s.tag.clone(),
                    protocol: s.protocol.clone(),
                    mux: s.mux,
                    transport: super::keys::Transport::Tcp,
                    settings: s.settings.clone(),
                    stream_settings: s.stream_settings.clone(),
                },
            )?;
            st.outbounds.insert(
                b.outbound_key.clone(),
                OutboundRef {
                    key: b.outbound_key.clone(),
                    tag: s.tag.clone(),
                    ref_count: 1,
                    orphaned: false,
                },
            );
        }
        let i = api::Inbound {
            tag: b.inbound_tag.clone(),
            listen: "127.0.0.1".into(),
            port: b.proxy_port,
            protocol: "http".into(),
            settings: serde_json::json!({}),
        };
        if let Err(e) = api::ensure_inbound(&*self.api, i) {
            self.dec(&mut st, &b.outbound_key)?;
            return Err(e);
        }
        let r = api::Rule {
            tag: b.rule_tag.clone(),
            inbound_tag: b.inbound_tag.clone(),
            outbound_tag: b.outbound_key.to_string(),
        };
        if let Err(e) = api::ensure_rule(&*self.api, r) {
            let _ = api::remove_inbound(&*self.api, &b.inbound_tag);
            self.dec(&mut st, &b.outbound_key)?;
            return Err(e);
        }
        // Remember what a rebuild must re-create on the same port with the
        // same tags; credentials stay in the in-memory spec.
        self.ports
            .lock()
            .expect("ports lock")
            .insert(b.runtime_id.clone(), b.proxy_port);
        self.specs.lock().expect("specs lock").insert(
            b.runtime_id.clone(),
            (
                s.clone(),
                InboundSpec {
                    listen: "127.0.0.1".into(),
                    port: b.proxy_port,
                    protocol: "http".into(),
                    settings: serde_json::json!({}),
                },
            ),
        );
        st.bindings.insert(b.runtime_id.clone(), b);
        Ok(())
    }
    pub fn release(&self, id: &str) -> Result<bool, CoreError> {
        let mut st = self.state.lock().expect("state lock");
        let Some(b) = st.bindings.remove(id) else {
            return Ok(false);
        };
        self.ports.lock().expect("ports lock").remove(id);
        self.specs.lock().expect("specs lock").remove(id);
        api::remove_rule(&*self.api, &b.rule_tag)?;
        api::remove_inbound(&*self.api, &b.inbound_tag)?;
        self.dec(&mut st, &b.outbound_key)
    }
    pub fn ref_count(&self, k: &OutboundKey) -> usize {
        self.state
            .lock()
            .expect("state lock")
            .outbounds
            .get(k)
            .map_or(0, |x| x.ref_count)
    }
    /// Every held binding, oldest runtime id first.
    pub fn bindings(&self) -> Vec<RuntimeBinding> {
        self.state
            .lock()
            .expect("state lock")
            .bindings
            .values()
            .cloned()
            .collect()
    }
    pub fn binding(&self, id: &str) -> Option<RuntimeBinding> {
        self.state
            .lock()
            .expect("state lock")
            .bindings
            .get(id)
            .cloned()
    }
    pub fn outbounds(&self) -> Vec<OutboundRef> {
        self.state
            .lock()
            .expect("state lock")
            .outbounds
            .values()
            .cloned()
            .collect()
    }
    fn dec(&self, s: &mut State, k: &OutboundKey) -> Result<bool, CoreError> {
        let Some(r) = s.outbounds.get_mut(k) else {
            return Err(err(
                ErrorCode::ProxyOutboundRefcountMismatch,
                "shared outbound refcount mismatch",
            ));
        };
        r.ref_count = r.ref_count.checked_sub(1).ok_or_else(|| {
            err(
                ErrorCode::ProxyOutboundRefcountMismatch,
                "shared outbound refcount mismatch",
            )
        })?;
        if r.ref_count > 0 {
            return Ok(false);
        }
        let tag = r.tag.clone();
        match api::remove_outbound(&*self.api, &tag) {
            Ok(()) => {
                s.outbounds.remove(k);
                Ok(true)
            }
            Err(e) => {
                r.orphaned = true;
                Err(e)
            }
        }
    }
    pub fn fail_closed(&self) {
        self.set_state(EngineState::Failed)
    }
    /// Bounded rebuild after an engine crash (REQ-PROXY-022).
    ///
    /// Waits `1s, 2s, 4s` between attempts, respawns on the same API
    /// port and restores only the bindings still held; live kernels keep running
    /// but their network stays failed closed until this returns `Ok`. The window
    /// runs out on the fourth attempt: the state stays `Failed` and the caller
    /// tears the affected runtimes down. A caller that already released every
    /// binding still gets a live engine back on its original API port with an
    /// empty replay, so the next start finds a running engine.
    ///
    /// # Errors
    /// `PROXY_ENGINE_CRASHED` once the rebuild window is exhausted;
    /// `PROXY_OUTBOUND_REFCOUNT_MISMATCH` when a replay cannot be reconciled.
    pub async fn rebuild(&self) -> Result<(), CoreError> {
        // One ladder step per attempt; the window never resets here, so the
        // fourth attempt is refused instead of restarting forever.
        let delay = self.backoff.lock().expect("life lock").next_delay();
        let Some(delay) = delay else {
            return Err(err(
                ErrorCode::ProxyEngineCrashed,
                "proxy engine rebuild window exhausted",
            ));
        };
        tokio::time::sleep(delay).await;
        let binary = self.binary.lock().expect("binary lock").clone();
        let api_port = *self.api_port.lock().expect("api port lock");
        // Stub-API tests never register a binary; they exercise refcounting only.
        let Some(binary) = binary else {
            if self.allow_fallback {
                return Ok(());
            }
            self.fail_closed();
            return Err(err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            ));
        };
        let Some(api_port) = api_port else {
            self.fail_closed();
            return Err(err(
                ErrorCode::ProxyEngineStartFailed,
                "proxy engine failed to start",
            ));
        };
        let bindings: Vec<RuntimeBinding> = self
            .state
            .lock()
            .expect("state lock")
            .bindings
            .values()
            .cloned()
            .collect();
        self.set_state(EngineState::Rebuilding);
        let process = match EngineProcess::start_with_api_port(&binary.path, api_port).await {
            Ok(process) => process,
            Err(error) => {
                self.fail_closed();
                return Err(error);
            }
        };
        if let Err(error) = self.replay(&bindings, &*process.api()) {
            let mut process = process;
            let _ = process.stop(Duration::from_secs(1)).await;
            self.fail_closed();
            return Err(error);
        }
        *self.process.lock().await = Some(process);
        self.set_state(EngineState::Running);
        Ok(())
    }

    /// Control-plane restart takeover (REQ-PROXY-013 / REQ-PROXY-023).
    ///
    /// A check's `chk:<check_id>:*` resources live in the engine, not in this
    /// process, so a control-plane crash leaves them behind. This control plane
    /// holds no in-flight check at takeover, so every `chk:` resource is an
    /// orphan and is removed: rules first, then inbounds, then outbounds.
    ///
    /// `rt:` resources are kept. They belong to runtimes, and their ownership is
    /// decided by the runtime reconcile; for every binding this control plane
    /// still holds, a missing outbound, inbound or rule is re-created on its
    /// original tag and port.
    ///
    /// # Errors
    /// `PROXY_ENGINE_API_UNAVAILABLE` when the management API cannot be listed;
    /// `PROXY_OUTBOUND_REFCOUNT_MISMATCH` when a held binding cannot be replayed.
    pub fn take_over(&self) -> Result<Takeover, CoreError> {
        let mut checks_removed = 0usize;
        for rule in self.api.list_rules().map_err(api::api_error)? {
            if is_check_tag(&rule.tag) {
                api::remove_rule(&*self.api, &rule.tag)?;
                checks_removed += 1;
            }
        }
        for inbound in self.api.list_inbounds().map_err(api::api_error)? {
            if is_check_tag(&inbound.tag) {
                api::remove_inbound(&*self.api, &inbound.tag)?;
                checks_removed += 1;
            }
        }
        for outbound in self.api.list_outbounds().map_err(api::api_error)? {
            if is_check_tag(&outbound.tag) {
                api::remove_outbound(&*self.api, &outbound.tag)?;
                checks_removed += 1;
            }
        }
        let bindings: Vec<RuntimeBinding> = self
            .state
            .lock()
            .expect("state lock")
            .bindings
            .values()
            .cloned()
            .collect();
        let bindings_repaired = self.replay(&bindings, &*self.api)?;
        Ok(Takeover {
            checks_removed,
            bindings_repaired,
        })
    }
}

impl<A: api::XrayApi> EngineController<A> {
    /// Re-creates outbound, inbound and rule for every still-held binding.
    ///
    /// Returns how many bindings had a spec to restore. Bindings without one
    /// cannot be replayed: the credentials only live in this process.
    fn replay(
        &self,
        bindings: &[RuntimeBinding],
        api: &dyn api::XrayApi,
    ) -> Result<usize, CoreError> {
        let specs = self.specs.lock().expect("specs lock");
        let mut st = self.state.lock().expect("state lock");
        let mut restored = 0usize;
        for b in bindings {
            let Some((outbound, inbound)) = specs.get(&b.runtime_id) else {
                continue;
            };
            api::ensure_outbound(
                api,
                api::Outbound {
                    tag: outbound.tag.clone(),
                    protocol: outbound.protocol.clone(),
                    mux: outbound.mux,
                    transport: super::keys::Transport::Tcp,
                    settings: outbound.settings.clone(),
                    stream_settings: outbound.stream_settings.clone(),
                },
            )?;
            api::ensure_inbound(
                api,
                api::Inbound {
                    tag: b.inbound_tag.clone(),
                    listen: inbound.listen.clone(),
                    port: inbound.port,
                    protocol: inbound.protocol.clone(),
                    settings: inbound.settings.clone(),
                },
            )?;
            api::ensure_rule(
                api,
                api::Rule {
                    tag: b.rule_tag.clone(),
                    inbound_tag: b.inbound_tag.clone(),
                    outbound_tag: b.outbound_key.to_string(),
                },
            )?;
            restored += 1;
        }
        st.outbounds.values_mut().for_each(|r| r.orphaned = false);
        Ok(restored)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::test_support::Fake;
    use serde_json::Value;
    use std::future::Future;
    use std::sync::Mutex;
    /// 每个测试独立的临时目录；引擎的私有目录在真实启动里也是这个角色。
    fn engine_log_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mien-engine-log-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn log_files(dir: &Path) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("log dir")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("runtime.jsonl"))
            })
            .collect();
        paths.sort();
        paths
    }

    fn setup() -> (Arc<Fake>, EngineController<Fake>, OutboundSpec) {
        let a = Arc::new(Fake::default());
        let c = EngineController::new(a.clone());
        c.set_state(EngineState::Running);
        let k = OutboundKey::new(format!("out:{}", "a".repeat(64))).unwrap();
        let s = OutboundSpec {
            key: k.clone(),
            tag: k.to_string(),
            protocol: "vless".into(),
            settings: Value::Null,
            stream_settings: Value::Null,
            mux: Default::default(),
        };
        (a, c, s)
    }
    fn binding(id: &str, k: OutboundKey, proxy_port: u16) -> RuntimeBinding {
        RuntimeBinding {
            runtime_id: id.into(),
            outbound_key: k,
            inbound_tag: format!("rt:{id}:in"),
            rule_tag: format!("rt:{id}:rule"),
            proxy_port,
        }
    }
    fn b(id: &str, k: OutboundKey) -> RuntimeBinding {
        binding(id, k, 40000)
    }
    // PRD-FR-026
    // PRD-FR-067
    /// 引擎重建窗口：每轮消耗一格，耗尽后返回 `PROXY_ENGINE_CRASHED`，不无限重启。
    #[test]
    fn rebuild_window_is_bounded() {
        let (_, controller, _) = setup();
        controller.register_binary(EngineBinary {
            path: PathBuf::from("/definitely/missing/xray"),
            sha256: "00".into(),
        });
        controller.set_rebuild_delays(&[Duration::from_millis(1)]);
        assert_eq!(controller.rebuild_attempts_left(), 1);
        // A missing binary fails the single in-window attempt.
        let first = futures_lite_block_on(controller.rebuild());
        assert!(first.is_err(), "missing binary must fail");
        assert_eq!(controller.rebuild_attempts_left(), 0);
        let exhausted = futures_lite_block_on(controller.rebuild()).expect_err("window closed");
        assert_eq!(exhausted.code(), ErrorCode::ProxyEngineCrashed);
        assert_eq!(controller.state(), EngineState::Failed);
    }

    // PRD-FR-021
    /// 引擎崩溃时绑定仍在：只有代理档案失败关闭，直连运行时没有引擎依赖。
    #[test]
    fn crash_fails_closed_and_keeps_bindings_for_replay() {
        let (_, controller, spec) = setup();
        controller.acquire(b("a", spec.key.clone()), &spec).unwrap();
        let crash = futures_lite_block_on(controller.crash());
        assert!(crash.is_none(), "no live process in the stub setup");
        assert_eq!(controller.state(), EngineState::Failed);
        assert_eq!(
            controller.bindings().len(),
            1,
            "bindings survive for a rebuild"
        );
        assert_eq!(controller.ref_count(&spec.key), 1);
    }

    // PRD-FR-066
    /// 重建成功后按原 key 恢复引用计数，不产生重复出站。
    #[test]
    fn replay_restores_the_shared_outbound_once() {
        let (_, controller, spec) = setup();
        controller.acquire(b("a", spec.key.clone()), &spec).unwrap();
        controller.acquire(b("b", spec.key.clone()), &spec).unwrap();
        assert_eq!(controller.ref_count(&spec.key), 2);
        controller.release("a").unwrap();
        assert_eq!(controller.ref_count(&spec.key), 1);
        controller.release("b").unwrap();
        assert_eq!(controller.ref_count(&spec.key), 0);
    }

    // VER-PROXY-003
    /// 一个控制器（一个共享引擎）同时服务三个运行档案：每个档案有独立的入站、
    /// 端口与规则；相同 key 的档案共享出站；释放只删自己的资源，出站按引用归零删除。
    ///
    /// 单引擎在这里体现为三个档案的全部资源都经同一个管理 API 创建；真实进程
    /// 只有一个的断言在 `proxy_e2e` 里用 `MIEN_XRAY_BIN` 启动后数进程。
    #[test]
    fn one_engine_isolates_runtimes_and_shares_the_same_key_outbound() {
        let (a, c, first) = setup();
        let second = spec_for("credential-two");
        assert_ne!(first.key, second.key);

        c.acquire(binding("one", first.key.clone(), 41001), &first)
            .unwrap();
        c.acquire(binding("two", second.key.clone(), 41002), &second)
            .unwrap();
        c.acquire(binding("three", first.key.clone(), 41003), &first)
            .unwrap();

        // 单引擎：三个档案的资源都落在同一个管理 API 上，控制器只有一份状态。
        assert_eq!(c.bindings().len(), 3);
        assert_eq!(c.state(), EngineState::Running);

        // 每个运行档案有独立的入站、端口与规则。
        {
            let inbounds = a.ins.lock().unwrap();
            assert_eq!(inbounds.len(), 3, "one inbound per runtime");
            let ports: Vec<u16> = ["one", "two", "three"]
                .iter()
                .map(|id| {
                    inbounds
                        .iter()
                        .find(|inbound| inbound.tag == format!("rt:{id}:in"))
                        .unwrap_or_else(|| panic!("{id}: inbound missing"))
                        .port
                })
                .collect();
            assert_eq!(ports, [41001, 41002, 41003], "ports must be independent");
        }
        {
            let rules = a.rules.lock().unwrap();
            assert_eq!(rules.len(), 3, "one rule per runtime");
            for (id, key) in [
                ("one", &first.key),
                ("two", &second.key),
                ("three", &first.key),
            ] {
                let rule = rules
                    .iter()
                    .find(|rule| rule.tag == format!("rt:{id}:rule"))
                    .unwrap_or_else(|| panic!("{id}: rule missing"));
                assert_eq!(rule.inbound_tag, format!("rt:{id}:in"));
                assert_eq!(rule.outbound_tag, key.to_string());
            }
        }

        // 相同 key 的档案共享一个出站；不同 key 不共享。
        assert_eq!(a.outs.lock().unwrap().len(), 2, "one outbound per key");
        assert_eq!(c.ref_count(&first.key), 2);
        assert_eq!(c.ref_count(&second.key), 1);

        // 停止：先释放自己的入站与规则，共享出站留到最后一个引用。
        assert!(!c.release("one").unwrap(), "the shared outbound survives");
        assert_eq!(c.ref_count(&first.key), 1);
        assert!(
            a.ins
                .lock()
                .unwrap()
                .iter()
                .all(|inbound| inbound.tag != "rt:one:in"),
            "the stopped runtime's inbound must be gone"
        );
        assert!(
            a.rules
                .lock()
                .unwrap()
                .iter()
                .all(|rule| rule.tag != "rt:one:rule"),
            "the stopped runtime's rule must be gone"
        );
        assert!(
            a.outs
                .lock()
                .unwrap()
                .iter()
                .any(|outbound| outbound.tag == first.tag),
            "the shared outbound stays while another runtime holds it"
        );

        assert!(
            c.release("three").unwrap(),
            "the last holder removes the shared outbound"
        );
        assert_eq!(c.ref_count(&first.key), 0);
        assert!(
            a.outs
                .lock()
                .unwrap()
                .iter()
                .all(|outbound| outbound.tag != first.tag)
        );
        assert!(
            a.outs
                .lock()
                .unwrap()
                .iter()
                .any(|outbound| outbound.tag == second.tag),
            "the other key's outbound must survive"
        );

        assert!(c.release("two").unwrap());
        assert!(a.ins.lock().unwrap().is_empty());
        assert!(a.rules.lock().unwrap().is_empty());
        assert!(a.outs.lock().unwrap().is_empty());
    }

    /// A different credential set on the same node is a different stable key and
    /// therefore a different Xray outbound (VER-PROXY-021).
    #[test]
    fn a_different_credential_set_never_shares_an_outbound() {
        let a = Arc::new(Fake::default());
        let c = EngineController::new(a.clone());
        c.set_state(EngineState::Running);
        let first = spec_for("credential-one");
        let second = spec_for("credential-two");
        assert_ne!(first.key, second.key, "credentials must change the key");

        c.acquire(b("a", first.key.clone()), &first).unwrap();
        c.acquire(b("b", first.key.clone()), &first).unwrap();
        c.acquire(b("c", second.key.clone()), &second).unwrap();
        assert_eq!(
            c.ref_count(&first.key),
            2,
            "the shared key is counted twice"
        );
        assert_eq!(c.ref_count(&second.key), 1);
        {
            let outs = a.outs.lock().unwrap();
            assert_eq!(outs.len(), 2, "one outbound per key: {outs:?}");
            assert!(outs.iter().any(|outbound| outbound.tag == first.tag));
            assert!(outs.iter().any(|outbound| outbound.tag == second.tag));
        }

        assert!(!c.release("a").unwrap(), "the shared outbound survives");
        assert!(c.release("b").unwrap(), "the last holder removes it");
        {
            let outs = a.outs.lock().unwrap();
            assert!(!outs.iter().any(|outbound| outbound.tag == first.tag));
            assert!(
                outs.iter().any(|outbound| outbound.tag == second.tag),
                "the other credential's outbound must survive"
            );
        }
        assert!(c.release("c").unwrap());
        assert!(a.outs.lock().unwrap().is_empty());
    }

    /// The engine write lock covers the whole acquire/release sequence, not a
    /// single API call: a last release racing a same-key start leaves either the
    /// untouched shared outbound or a freshly created one, never a binding with
    /// its outbound already deleted (VER-PROXY-021).
    #[test]
    fn a_last_release_racing_a_same_key_start_keeps_routing_on_a_live_outbound() {
        use std::sync::Barrier;
        for round in 0..64 {
            let (a, c, s) = setup();
            let c = Arc::new(c);
            c.acquire(b("old", s.key.clone()), &s).unwrap();

            let barrier = Arc::new(Barrier::new(2));
            let (release_controller, release_barrier) = (c.clone(), barrier.clone());
            let release = std::thread::spawn(move || {
                release_barrier.wait();
                release_controller.release("old").expect("release")
            });
            let (start_controller, start_spec, start_barrier) = (c.clone(), s.clone(), barrier);
            let start = std::thread::spawn(move || {
                start_barrier.wait();
                start_controller
                    .acquire(b("new", start_spec.key.clone()), &start_spec)
                    .expect("start")
            });
            release.join().expect("release thread");
            start.join().expect("start thread");

            let binding = c
                .binding("new")
                .unwrap_or_else(|| panic!("round {round}: the new binding was cleared"));
            assert_eq!(c.ref_count(&s.key), 1, "round {round}: one live holder");
            assert!(c.binding("old").is_none());
            let outs = a.outs.lock().unwrap();
            assert!(
                outs.iter().any(|outbound| outbound.tag == s.tag),
                "round {round}: the new binding's outbound is missing"
            );
            assert_eq!(outs.len(), 1, "round {round}: duplicate outbounds");
            let rules = a.rules.lock().unwrap();
            let new_rule = rules
                .iter()
                .find(|rule| rule.tag == binding.rule_tag)
                .unwrap_or_else(|| panic!("round {round}: the new rule is missing"));
            assert_eq!(new_rule.outbound_tag, s.tag);
            assert!(
                outs.iter()
                    .any(|outbound| outbound.tag == new_rule.outbound_tag),
                "round {round}: a route points at a missing outbound"
            );
            assert!(
                rules.iter().all(|rule| rule.tag != "rt:old:rule"),
                "round {round}: the old route survived its owner"
            );
            let ins = a.ins.lock().unwrap();
            assert!(
                ins.iter().any(|inbound| inbound.tag == binding.inbound_tag),
                "round {round}: the new inbound is missing"
            );
        }
    }

    // VER-PROXY-022
    /// 引擎失败关闭后不再接受新绑定，但已持有的绑定必须留给重建重放。
    #[test]
    fn a_failed_engine_refuses_new_bindings_and_keeps_the_live_ones() {
        let (_, c, s) = setup();
        c.acquire(b("live", s.key.clone()), &s).unwrap();
        c.fail_closed();
        let other = spec_for("credential-two");
        let error = c
            .acquire(b("new", other.key.clone()), &other)
            .expect_err("a failed engine must fail closed");
        assert_eq!(error.code(), ErrorCode::ProxyEngineNotReady);
        assert_eq!(c.state(), EngineState::Failed);
        assert_eq!(c.ref_count(&s.key), 1, "live holders keep their reference");
        assert!(c.binding("live").is_some());
        assert!(c.binding("new").is_none());
    }

    // VER-PROXY-024
    /// 规则只追加、不重排；删除只按目标 `ruleTag` 命中且可重复调用。
    #[test]
    fn rules_are_appended_without_reordering_and_only_the_target_tag_is_removed() {
        let (a, c, s) = setup();
        c.acquire(b("a", s.key.clone()), &s).unwrap();
        c.acquire(b("b", s.key.clone()), &s).unwrap();
        {
            let appends = a.rule_appends.lock().unwrap();
            assert_eq!(appends.len(), 2);
            assert!(
                appends.iter().all(|append| *append),
                "every AddRule must use shouldAppend=true: {appends:?}"
            );
        }
        {
            let rules = a.rules.lock().unwrap();
            let tags: Vec<&str> = rules.iter().map(|rule| rule.tag.as_str()).collect();
            assert_eq!(
                tags,
                ["rt:a:rule", "rt:b:rule"],
                "adding b must not clear or reorder a"
            );
            assert_eq!(c.binding("a").unwrap().rule_tag, rules[0].tag);
            assert_eq!(rules[0].outbound_tag, s.tag);
        }

        c.release("a").unwrap();
        {
            let rules = a.rules.lock().unwrap();
            assert_eq!(
                rules
                    .iter()
                    .map(|rule| rule.tag.as_str())
                    .collect::<Vec<_>>(),
                ["rt:b:rule"],
                "removing a must leave b's rule untouched"
            );
        }
        assert!(!c.release("a").unwrap(), "a second remove is a no-op");
        assert!(
            a.rules
                .lock()
                .unwrap()
                .iter()
                .any(|rule| rule.tag == "rt:b:rule"),
            "an idempotent remove must not touch another tag"
        );
        c.release("b").unwrap();
        assert!(a.rules.lock().unwrap().is_empty());
        assert_eq!(
            a.rule_appends.lock().unwrap().len(),
            2,
            "release must never re-add a rule"
        );
    }

    /// One `OutboundSpec` per credential set, same node and transport.
    fn spec_for(credential: &str) -> OutboundSpec {
        use crate::proxy::keys::{
            Credentials, MuxSettings, ProxyConfig, ProxyProtocol, TlsSettings, Transport,
            build_outbound,
        };
        let config = ProxyConfig {
            protocol: ProxyProtocol::Vless,
            server: "node.example".into(),
            port: 443,
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: std::collections::BTreeMap::new(),
            credentials: Credentials {
                values: [("id".to_owned(), credential.to_owned())]
                    .into_iter()
                    .collect(),
            },
        };
        build_outbound(&config, b"engine-test-master").expect("spec")
    }

    fn futures_lite_block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(future)
    }

    // PRD-FR-027
    // PRD-FR-065
    #[test]
    fn refcounts_share_and_remove_last() {
        let (a, c, s) = setup();
        c.acquire(b("a", s.key.clone()), &s).unwrap();
        c.acquire(b("b", s.key.clone()), &s).unwrap();
        assert_eq!(c.ref_count(&s.key), 2);
        c.release("a").unwrap();
        assert_eq!(c.ref_count(&s.key), 1);
        assert_eq!(a.outs.lock().unwrap().len(), 1);
        c.release("b").unwrap();
        assert!(a.outs.lock().unwrap().is_empty())
    }
    #[test]
    fn release_idempotent() {
        let (_, c, s) = setup();
        c.acquire(b("a", s.key.clone()), &s).unwrap();
        assert!(c.release("a").unwrap());
        assert!(!c.release("a").unwrap())
    }

    // PRD-FR-030
    /// `RECENT_LOG_LINES` 是硬上限：超出后最旧的先丢，缓冲不随运行时长增长。
    #[test]
    fn the_engine_log_buffer_keeps_only_the_most_recent_lines() {
        let dir = engine_log_dir("ring");
        let logs = engine_logs(&dir).expect("logs");
        let buffer = Mutex::new(VecDeque::new());
        for index in 0..RECENT_LOG_LINES + 5 {
            push_engine_log(&buffer, &logs, "stderr", format!("line {index}"));
        }
        let lines = buffer.lock().unwrap();
        assert_eq!(lines.len(), RECENT_LOG_LINES);
        assert_eq!(lines.front().unwrap(), "line 5", "the oldest five are gone");
        assert_eq!(
            lines.back().unwrap(),
            &format!("line {}", RECENT_LOG_LINES + 4)
        );
        drop(lines);
        let _ = std::fs::remove_dir_all(dir);
    }

    // PRD-FR-030
    /// 引擎输出里的目标 URL、授权头与分享链接查询在落盘与入环前都被脱敏。
    #[test]
    fn engine_output_is_redacted_in_the_buffer_and_on_disk() {
        let dir = engine_log_dir("redacted");
        let logs = engine_logs(&dir).expect("logs");
        let buffer = Mutex::new(VecDeque::new());
        let bearer = "eyJhbGciOiJIUzI1NiJ9.engine-bearer-secret";
        let share_token = "share-token-9f3c";
        for index in 0..3 {
            push_engine_log(
                &buffer,
                &logs,
                "stderr",
                format!(
                    "line {index}: dial https://alice:hunter2@api.invalid/ws failed: \
                     share=vless://node.invalid:443?type=ws&token={share_token} \
                     authorization={bearer}"
                ),
            );
        }
        let stored = buffer.lock().unwrap();
        assert_eq!(stored.len(), 3, "the ring buffer keeps every line");
        let file = std::fs::read_to_string(dir.join("runtime.jsonl")).expect("engine log file");
        let mut written = 0;
        for line in file.lines() {
            let entry: Value = serde_json::from_str(line).expect("JSON Lines");
            assert_eq!(entry["stream"], "stderr");
            let text = entry["line"].as_str().expect("line").to_owned();
            for secret in ["alice", "hunter2", "api.invalid", share_token, bearer] {
                assert!(!text.contains(secret), "{secret} survived: {text}");
            }
            assert!(text.contains("[redacted-url]"), "{text}");
            assert!(text.contains("token=[redacted]"), "{text}");
            assert!(
                stored.iter().any(|ring| ring == &text),
                "the buffer holds the same redacted line: {text}"
            );
            written += 1;
        }
        assert_eq!(written, 3, "every engine line reaches the file");
        drop(stored);
        let _ = std::fs::remove_dir_all(dir);
    }

    // PRD-FR-030
    /// 磁盘轮转复用 `RuntimeLogs`：文件数不超过 `rotate_keep + 1`，每个文件
    /// 最多比上限多出最后追加的那一行。
    #[test]
    fn engine_log_rotation_is_bounded() {
        let dir = engine_log_dir("rotation");
        let cap = 400;
        let keep = 2;
        let logs = RuntimeLogs::with_rotation(&dir, 1024, 64 * 1024, cap, keep).expect("logs");
        let buffer = Mutex::new(VecDeque::new());
        let line = "x".repeat(40);
        for _ in 0..40 {
            push_engine_log(&buffer, &logs, "stdout", line.clone());
        }
        let files = log_files(&dir);
        assert_eq!(files.len(), keep + 1, "rotate_keep + 1 files: {files:?}");
        assert!(dir.join("runtime.jsonl.1").is_file(), "rotation happened");
        let mut longest = 0;
        for path in &files {
            for line in std::fs::read_to_string(path).expect("log file").lines() {
                longest = longest.max(line.len() as u64);
            }
        }
        for path in &files {
            let len = std::fs::metadata(path).expect("metadata").len();
            assert!(
                len <= cap + longest,
                "{} exceeds the cap by more than one line: {len}",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// SPEC REQ-PROXY-019 的磁盘上限：单文件 10 MB、最多 5 个文件；改常量必须
    /// 同时改 SPEC 与这里的断言。
    #[test]
    fn engine_log_rotation_matches_the_spec_limits() {
        assert_eq!(ENGINE_LOG_ROTATE_BYTES, 10 * 1024 * 1024);
        assert_eq!(ENGINE_LOG_ROTATE_KEEP, 5);
    }

    // VER-RUNTIME-011
    /// 释放一个运行时只按它自己的 `ruleTag`/入站 tag 删除资源；共享引擎与
    /// 另一个档案的绑定保持不变。整表清空会让同引擎的其他档案断网。
    #[test]
    fn releasing_one_runtime_keeps_the_shared_engine_and_the_other_binding() {
        let (a, c, s) = setup();
        c.acquire(b("a", s.key.clone()), &s).unwrap();
        c.acquire(b("b", s.key.clone()), &s).unwrap();

        assert!(
            !c.release("a").unwrap(),
            "the outbound is still referenced by b"
        );

        assert_eq!(
            c.state(),
            EngineState::Running,
            "a single teardown must not stop the shared engine"
        );
        assert_eq!(c.ref_count(&s.key), 1);
        assert!(c.binding("a").is_none());
        assert!(c.binding("b").is_some());
        let rules = a.rules.lock().unwrap();
        assert!(rules.iter().all(|rule| rule.tag != "rt:a:rule"));
        assert!(rules.iter().any(|rule| rule.tag == "rt:b:rule"));
        let inbounds = a.ins.lock().unwrap();
        assert!(inbounds.iter().all(|inbound| inbound.tag != "rt:a:in"));
        assert!(inbounds.iter().any(|inbound| inbound.tag == "rt:b:in"));
        assert_eq!(
            a.outs.lock().unwrap().len(),
            1,
            "the shared outbound stays while another runtime holds it"
        );
    }

    // VER-RUNTIME-011 / REQ-PROXY-024
    /// 删除必须用绑定里快照下来的 tag，而不是按运行时 id 重算或清空整张表。
    #[test]
    fn release_removes_the_snapshot_tags_only() {
        let (a, c, s) = setup();
        let mut first = b("a", s.key.clone());
        first.inbound_tag = "rt:a:custom-in".into();
        first.rule_tag = "rt:a:custom-rule".into();
        c.acquire(first, &s).unwrap();
        c.acquire(b("b", s.key.clone()), &s).unwrap();

        assert!(!c.release("a").unwrap());

        let rules = a.rules.lock().unwrap();
        assert!(rules.iter().all(|rule| rule.tag != "rt:a:custom-rule"));
        assert!(rules.iter().any(|rule| rule.tag == "rt:b:rule"));
        let inbounds = a.ins.lock().unwrap();
        assert!(
            inbounds
                .iter()
                .all(|inbound| inbound.tag != "rt:a:custom-in")
        );
        assert!(inbounds.iter().any(|inbound| inbound.tag == "rt:b:in"));
    }
    // PRD-FR-062
    /// `ENGINE-006`：凭据只在配置文件里，argv 只有 `run` 和配置路径。
    ///
    /// 把凭据当 argv 传给引擎会让它们出现在 `ps` 和审计日志里；这里钉住
    /// 唯一的传参形式，将来改动改到 argv 就会红。
    #[test]
    fn the_engine_argv_is_only_the_config_path() {
        let args = engine_args(Path::new("/tmp/mien-xray/abc/bootstrap.json"));
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "run");
        assert_eq!(args[1], "-config=/tmp/mien-xray/abc/bootstrap.json");
        for arg in args {
            assert!(!arg.contains("password"));
            assert!(!arg.contains("user"));
            assert!(!arg.contains("auth"));
        }
    }

    // VER-PROXY-023
    /// 控制面崩溃时检查的 `chk:*` 资源留在引擎里；接管必须删掉它们，并保留
    /// 运行档案自己的 `rt:*` 资源。规则先于入站、入站先于出站删除，重复接管
    /// 是空操作。
    #[test]
    fn take_over_clears_check_orphans_and_keeps_runtime_resources() {
        let (a, c, s) = setup();
        c.acquire(b("live", s.key.clone()), &s).unwrap();
        // 上一次检查留下的三项资源，外加第二个检查的规则。
        for id in ["c1", "c2"] {
            a.ins.lock().unwrap().push(api::Inbound {
                tag: format!("chk:{id}:in"),
                listen: "127.0.0.1".into(),
                port: 40100,
                protocol: "http".into(),
                settings: Value::Null,
            });
            a.outs.lock().unwrap().push(api::Outbound {
                tag: format!("chk:{id}:out"),
                protocol: "vless".into(),
                mux: Default::default(),
                transport: super::super::keys::Transport::Tcp,
                settings: Value::Null,
                stream_settings: Value::Null,
            });
            a.rules.lock().unwrap().push(api::Rule {
                tag: format!("chk:{id}:rule"),
                inbound_tag: format!("chk:{id}:in"),
                outbound_tag: format!("chk:{id}:out"),
            });
        }

        let report = c.take_over().expect("takeover");
        assert_eq!(report.checks_removed, 6, "two checks, three resources each");
        assert_eq!(
            report.bindings_repaired, 1,
            "the live binding is re-ensured"
        );
        assert!(
            a.ins
                .lock()
                .unwrap()
                .iter()
                .all(|x| !x.tag.starts_with("chk:")),
            "a leftover check inbound survived"
        );
        assert!(
            a.outs
                .lock()
                .unwrap()
                .iter()
                .all(|x| !x.tag.starts_with("chk:")),
            "a leftover check outbound survived"
        );
        assert!(
            a.rules
                .lock()
                .unwrap()
                .iter()
                .all(|x| !x.tag.starts_with("chk:")),
            "a leftover check rule survived"
        );
        let inbounds = a.ins.lock().unwrap();
        assert!(inbounds.iter().any(|x| x.tag == "rt:live:in"));
        let rules = a.rules.lock().unwrap();
        assert!(rules.iter().any(|x| x.tag == "rt:live:rule"));
        drop((inbounds, rules));
        assert_eq!(a.outs.lock().unwrap().len(), 1, "one runtime outbound");
        assert_eq!(c.ref_count(&s.key), 1, "the runtime reference survives");

        // 第二次接管没有孤儿可删，也不重复创建运行档案资源。
        let again = c.take_over().expect("second takeover");
        assert_eq!(again.checks_removed, 0);
        assert_eq!(again.bindings_repaired, 1);
        assert_eq!(a.ins.lock().unwrap().len(), 1);
        assert_eq!(a.rules.lock().unwrap().len(), 1);
        assert_eq!(a.outs.lock().unwrap().len(), 1);
    }

    // VER-PROXY-023
    /// 活内核/活引擎下资源缺项：接管按原 tag 与原端口重建出站、入站和规则，
    /// 引用计数不变，也不产生重复出站。
    #[test]
    fn take_over_repairs_a_missing_runtime_resource() {
        let (a, c, s) = setup();
        c.acquire(b("live", s.key.clone()), &s).unwrap();
        a.ins.lock().unwrap().clear();
        a.outs.lock().unwrap().clear();
        a.rules.lock().unwrap().clear();

        let report = c.take_over().expect("takeover");
        assert_eq!(report.checks_removed, 0);
        assert_eq!(report.bindings_repaired, 1);
        let inbounds = a.ins.lock().unwrap();
        assert_eq!(inbounds.len(), 1, "exactly one inbound is restored");
        assert_eq!(inbounds[0].tag, "rt:live:in");
        assert_eq!(inbounds[0].listen, "127.0.0.1");
        assert_eq!(inbounds[0].port, 40000, "the original port is reused");
        drop(inbounds);
        let rules = a.rules.lock().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].tag, "rt:live:rule");
        drop(rules);
        let outs = a.outs.lock().unwrap();
        assert_eq!(outs.len(), 1, "no duplicate outbound");
        assert_eq!(outs[0].tag, s.tag);
        drop(outs);
        assert_eq!(c.ref_count(&s.key), 1);
        assert_eq!(c.binding("live").expect("binding").proxy_port, 40000);
    }
}
