//! 宿主状态：数据根、SQLite 仓储、运行时监督器与内核解析。
//!
//! 这里只依赖 `mien-core` 与 serde，不依赖 Tauri；`commands.rs` 是唯一适配层，
//! 因此本文件可以按 `#[path]` 直接编入宿主测试。

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mien_core::CoreError;
use mien_core::domain::profile::{
    CreateProfile, Profile, ProfileId, ProfileMode, ProfilePage, ProfilePatch, ProfileQuery,
    ProfileStatus,
};
use mien_core::error::ErrorCode;
use mien_core::fingerprint::capability::{NetworkDohMode, NetworkIpv6Mode};
use mien_core::fingerprint::spec::{FingerprintSpec, Network, Platform, Spoof, Webrtc, Window};
use mien_core::fingerprint::{CapabilityManifest, load_pinned_manifest};
use mien_core::ports::proxy::{
    ProxyId, ProxyInput, ProxyKind, ProxyPage, ProxyPatch, ProxyRepository, ProxySecret, ProxyView,
};
use mien_core::ports::repository::ProfileRepository;
use mien_core::proxy::api::{self, GrpcXrayApi, XrayApi};
use mien_core::proxy::attach::GatewayAttach;
use mien_core::proxy::engine::{EngineBinary, EngineController, EngineProcess};
use mien_core::proxy::keys::{
    Credentials, MuxSettings, OutboundSpec, ProxyConfig, ProxyProtocol, TlsSettings, Transport,
    build_outbound,
};
use mien_core::proxy::share_link::{ProxyDraft, ProxyDraftResponse, parse_share_link};
use mien_core::runtime::{
    Isolation, RestartPolicy, RuntimeSnapshot, RuntimeState, RuntimeSupervisor, SandboxGate,
    StartProfile,
};
use mien_core::secrets::MasterKey;
use mien_core::storage::{
    open_and_migrate, proxy::SqliteProxyRepository, sqlite::SqliteProfileRepository,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 内核可执行文件相对安装目录的候选位置（macOS 解包布局优先）。
const KERNEL_NAMES: [&str; 3] = ["Chromium.app/Contents/MacOS/Chromium", "Chromium", "chrome"];

/// 代理种类 → 引擎协议。清单声明为 Tier 之外的种类在这里被拒绝，不回退直连。
fn protocol_for(kind: ProxyKind) -> Result<ProxyProtocol, CoreError> {
    match kind {
        ProxyKind::Vless => Ok(ProxyProtocol::Vless),
        ProxyKind::Vmess => Ok(ProxyProtocol::Vmess),
        ProxyKind::Shadowsocks => Ok(ProxyProtocol::Shadowsocks),
        ProxyKind::Trojan => Ok(ProxyProtocol::Trojan),
        ProxyKind::Hysteria2 => Ok(ProxyProtocol::Hysteria2),
        ProxyKind::Wireguard => Ok(ProxyProtocol::Wireguard),
        ProxyKind::Http => Ok(ProxyProtocol::Http),
        ProxyKind::Https => Ok(ProxyProtocol::Https),
        ProxyKind::Socks5 => Ok(ProxyProtocol::Socks5),
    }
}

/// 引擎可执行文件：`MIEN_XRAY_BIN`（验收）优先，否则按安装目录解析；摘要缺失即空串。
fn xray_bin(data_root: &Path) -> (PathBuf, String) {
    let path = std::env::var_os("MIEN_XRAY_BIN")
        .map_or_else(|| data_root.join("xray").join("xray"), PathBuf::from);
    let sha256 = mien_core::kernel::registry::binary_sha256(&path).unwrap_or_default();
    (path, sha256)
}

/// `MIEN_RESTART=0` 关闭崩溃自动重启；默认开启有界阶梯。
fn restart_policy() -> RestartPolicy {
    match std::env::var("MIEN_RESTART").as_deref() {
        Ok("0") => RestartPolicy::none(),
        _ => RestartPolicy::bounded(),
    }
}

fn kernel_missing() -> CoreError {
    CoreError::validation(ErrorCode::KernelNotFound, "kernel executable is missing")
}

fn runtime_id(profile_id: &str) -> String {
    format!("rt-{profile_id}")
}

/// 内核平台片段，与安装目录 `kernels/<version>/<platform>/` 一致。
const fn platform_triplet() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(target_os = "macos") {
        "macos-x86_64"
    } else {
        "linux-x86_64"
    }
}

/// 通过校验的内核可执行文件：路径与其当前摘要。
#[derive(Debug, Clone)]
pub struct KernelBinary {
    pub path: PathBuf,
    pub sha256: String,
}

/// 指纹输入（`fingerprint-input.schema`）：不含 seed，seed 由宿主持有。
#[derive(Debug, Clone, Deserialize)]
pub struct FingerprintInput {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub seed: Option<u32>,
    pub platform: Platform,
    pub platform_version: String,
    pub brand: String,
    pub brand_version: String,
    pub hardware_concurrency: u32,
    pub languages: Vec<String>,
    pub timezone: String,
    pub window: Window,
    #[serde(default)]
    pub spoof: Option<Spoof>,
    #[serde(default)]
    pub webrtc: Option<Webrtc>,
    #[serde(default)]
    pub network: Option<Network>,
}

impl FingerprintInput {
    /// `seed_override` 优先（更新时保留已存 seed）；都不存在时生成新 seed。
    ///
    /// 构造后必须交给核心校验：桌面端以前直接返回，等于绕过了 `doh_mode`、
    /// `ipv6_mode` 与非代理 UDP 的 fail-closed 判定。
    fn into_spec(self, seed_override: Option<u32>) -> Result<FingerprintSpec, CoreError> {
        let seed = match seed_override.or(self.seed) {
            Some(seed) if seed != 0 => seed,
            _ => mien_core::fingerprint::spec::generate_seed()?,
        };
        let spec = FingerprintSpec {
            schema_version: self.schema_version,
            seed,
            platform: self.platform,
            platform_version: self.platform_version,
            brand: self.brand,
            brand_version: self.brand_version,
            hardware_concurrency: self.hardware_concurrency,
            languages: self.languages,
            timezone: self.timezone,
            window: self.window,
            spoof: self.spoof,
            webrtc: self.webrtc.unwrap_or(Webrtc {
                disable_non_proxied_udp: true,
            }),
            network: self.network.unwrap_or(Network {
                doh_mode: "disabled".to_owned(),
                ipv6_mode: "block".to_owned(),
            }),
        };
        mien_core::fingerprint::validate_spec(&spec)?;
        Ok(spec)
    }

    /// 带高级确认的构造：`disable_non_proxied_udp=false` 只有在确认后才放行，
    /// 并返回需要写审计的降级信号。
    ///
    /// # Errors
    ///
    /// 与 [`Self::into_spec`] 相同，另外在缺确认时拒绝降级。
    fn into_spec_acknowledged(
        self,
        seed_override: Option<u32>,
        acknowledged: bool,
    ) -> Result<
        (
            FingerprintSpec,
            Option<mien_core::fingerprint::NetworkDowngrade>,
        ),
        CoreError,
    > {
        let spec = self.into_spec(seed_override)?;
        let manifest = mien_core::fingerprint::CapabilityManifest::pinned()?;
        let validated =
            mien_core::fingerprint::validate_spec_acknowledged(&spec, &manifest, acknowledged)?;
        Ok((validated.explicit, validated.acknowledged_downgrade))
    }
}

const fn default_schema_version() -> u32 {
    mien_core::fingerprint::spec::SCHEMA_VERSION
}

/// 创建档案输入；`fingerprint` 缺省时使用宿主对齐的 `FingerprintSpec::host_aligned()`。
///
/// `REQ-FP-008`：默认画像与宿主一致；跨系统画像必须由调用方显式给出平台，
/// 并在启动时显式确认，不得由默认值静默选择。
///
/// 与 HTTP 的 `ProfileInput` 同样拒绝未声明字段：顶层 `window` 必须被拒，
/// 窗口只经 `fingerprint.window` 进入（`VER-PROFILE-014`）。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateProfileInput {
    pub name: String,
    #[serde(default)]
    pub fingerprint: Option<FingerprintInput>,
    #[serde(default)]
    pub mode: Option<ProfileMode>,
    #[serde(default)]
    pub start_url: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    /// 分组 ID；`None` 表示不分组。契约 `ProfileInput.group_id`。
    #[serde(default)]
    pub group_id: Option<String>,
    /// 标签名列表；不存在时按空列表处理。契约 `ProfileInput.tags`。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 代理绑定；`None` 表示直连模式。契约 `ProfileInput.proxy_id`。
    #[serde(default)]
    pub proxy_id: Option<String>,
    /// 目标内核版本；`None` 时用清单锁定的版本。契约 `ProfileInput.kernel_version`。
    #[serde(default)]
    pub kernel_version: Option<String>,
    /// 自动化 API（CDP）。契约 `ProfileInput.automation_api` 默认 false；
    /// 开启后运行中的内核才会暴露可连接的 CDP 端口。
    #[serde(default)]
    pub automation_api: Option<bool>,
}

/// 更新档案输入；只遍历给出的字段，seed 不可改。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateProfileInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub start_url: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<FingerprintInput>,
    #[serde(default)]
    pub mode: Option<ProfileMode>,
    #[serde(default)]
    pub automation_api: Option<bool>,
    /// 高级确认：允许把 `webrtc.disable_non_proxied_udp` 设为 `false`。
    #[serde(default)]
    pub acknowledge_non_proxied_udp_disable: Option<bool>,
    /// 三层区分：字段缺失＝不改，`null`＝清空，字符串＝设值。
    #[serde(default, deserialize_with = "double_option")]
    pub group_id: Option<Option<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub proxy_id: Option<Option<String>>,
}

/// 把 `null` 与"字段缺失"区分开：`null` 反序列化成 `Some(None)`，缺失才是 `None`。
/// 更新档案时前者表示清空、后者表示保持原值。
fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// 分页结果：`{ items, nextCursor? }`。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileListView {
    pub items: Vec<ProfileView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// 运行时视图，字段与 `Runtime` 契约一致。
#[derive(Debug, Clone, Serialize)]
pub struct RuntimeView {
    pub id: String,
    pub profile_id: String,
    pub state: RuntimeState,
    pub mode: ProfileMode,
    pub direct: bool,
    pub reduced_assurance: bool,
    pub isolation: Isolation,
    pub pid: Option<u32>,
    pub cdp_port: Option<u16>,
    pub proxy_port: Option<u16>,
    pub error_code: Option<String>,
}

impl From<&RuntimeSnapshot> for RuntimeView {
    fn from(snapshot: &RuntimeSnapshot) -> Self {
        Self {
            id: snapshot.runtime_id.clone(),
            profile_id: snapshot.profile_id.clone(),
            state: snapshot.state,
            mode: snapshot.mode,
            direct: snapshot.direct,
            reduced_assurance: snapshot.reduced_assurance,
            isolation: snapshot.isolation,
            pid: snapshot.pid,
            cdp_port: snapshot.cdp_port,
            proxy_port: snapshot.proxy_port,
            error_code: snapshot.error_code.clone(),
        }
    }
}

/// 档案视图：核心档案 + 运行时派生的证据字段（`Profile` 契约）。
#[derive(Debug, Clone, Serialize)]
pub struct ProfileView {
    #[serde(flatten)]
    pub profile: Profile,
    /// 分组 ID；契约 `Profile.group_id`。关系表里的值，`Profile` 结构本身不放。
    pub group_id: Option<String>,
    /// 标签名数组；契约 `Profile.tags`。
    pub tags: Vec<String>,
    pub isolation: Isolation,
    pub direct: bool,
    pub reduced_assurance: bool,
    pub limitations: Vec<String>,
    pub runtime: Option<RuntimeView>,
}

/// `runtime_start` 结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStartView {
    pub runtime_id: String,
    pub state: RuntimeState,
    pub mode: ProfileMode,
    pub isolation: Isolation,
    pub reduced_assurance: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ua_scope: Option<&'static str>,
    pub disclosures: Vec<String>,
}

/// `profile_logs` 结果：与 HTTP 端点同形的有界尾部。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogTailView {
    pub lines: Vec<String>,
    pub limit: usize,
    pub truncated: bool,
}

/// `runtime_status` / `runtime_stop` 结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatusView {
    pub state: RuntimeState,
    pub isolation: Isolation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cdp_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// `profiles_import` 单项结果（`ProfileImportResult.items`）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportItemView {
    pub index: usize,
    /// 成功项固定为 `imported`；部分失败不在本实现中产生。
    pub status: &'static str,
    pub profile: ProfileView,
    /// 该项的稳定错误或警告；成功导入时为空数组。
    pub errors: Vec<String>,
}

/// `profiles_import` 结果。
#[derive(Debug, Clone, Serialize)]
pub struct ImportResultView {
    pub items: Vec<ImportItemView>,
}

impl RuntimeStatusView {
    fn stopped() -> Self {
        Self {
            state: RuntimeState::Stopped,
            isolation: Isolation::Unknown,
            pid: None,
            cdp_port: None,
            proxy_port: None,
            error_code: None,
        }
    }

    fn from_snapshot(snapshot: &RuntimeSnapshot) -> Self {
        Self {
            state: snapshot.state,
            isolation: snapshot.isolation,
            pid: snapshot.pid,
            cdp_port: snapshot.cdp_port,
            proxy_port: snapshot.proxy_port,
            error_code: snapshot.error_code.clone(),
        }
    }
}

/// 代理检查的节点失败分类；取值属于 `docs/contracts/openapi.yaml` 的
/// `ProxyCheckErrorCode`。控制面失败（引擎、存储、代理不存在）不走这里。
///
/// `PROXY_AUTH_FAILED` 与 `PROXY_TLS_FAILED` 不在此处：引擎的 HTTP 入站把出站失败
/// 折叠成空的 5xx，控制面拿不到底层原因，因此不猜更细的码，统一报
/// `PROXY_CONNECTION_FAILED`（与服务端同一结论）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckFailure {
    ConnectionRefused,
    Timeout,
    ConnectionFailed,
    DnsFailed,
}

impl CheckFailure {
    const fn as_str(self) -> &'static str {
        match self {
            Self::ConnectionRefused => "PROXY_CONNECTION_REFUSED",
            Self::Timeout => "PROXY_TIMEOUT",
            Self::ConnectionFailed => "PROXY_CONNECTION_FAILED",
            Self::DnsFailed => "PROXY_DNS_FAILED",
        }
    }

    /// 稳定、脱敏的人读说明；不含节点地址、URL 或凭据。
    const fn message(self) -> &'static str {
        match self {
            Self::ConnectionRefused => "The proxy node refused the connection.",
            Self::Timeout => "The proxy check timed out.",
            Self::ConnectionFailed => "The proxy node could not be reached.",
            Self::DnsFailed => "The proxy node host could not be resolved.",
        }
    }
}

/// `ProxyCheck`（`docs/contracts/openapi.yaml`）：检查结果与
/// `proxies.last_check_json` 同一形状，字段名与 HTTP 契约一致（snake_case）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyCheck {
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub exit_ip: Option<String>,
    pub region: Option<String>,
    pub error_code: Option<String>,
    pub message: Option<String>,
    pub checked_at: String,
}

impl ProxyCheck {
    /// 成功：延迟必有；出口 IP 与地区只在回显端点给出时出现。
    fn success(latency_ms: i64, exit_ip: Option<String>, region: Option<String>) -> Self {
        Self {
            ok: true,
            latency_ms: Some(latency_ms),
            exit_ip,
            region,
            error_code: None,
            message: None,
            checked_at: mien_core::storage::now_utc(),
        }
    }

    /// 节点失败：`ok=false` + 稳定错误码，不 panic、不改写成控制面错误。
    fn failure(code: CheckFailure) -> Self {
        Self {
            ok: false,
            latency_ms: None,
            exit_ip: None,
            region: None,
            error_code: Some(code.as_str().to_owned()),
            message: Some(code.message().to_owned()),
            checked_at: mien_core::storage::now_utc(),
        }
    }
}

/// 探测目标：只接受 `http://host[:port][/path]`；拒绝 userinfo、https 与空主机。
#[derive(Clone)]
struct ProbeTarget {
    /// `host[:port]`，用于 `Host` 头与绝对 URI。
    authority: String,
    /// 以 `/` 开头的路径与查询串。
    path: String,
}

impl ProbeTarget {
    fn parse(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix("http://")?;
        let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
        if authority.is_empty()
            || authority.contains('@')
            || authority
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        Some(Self {
            authority: authority.to_owned(),
            path: format!("/{path}"),
        })
    }

    /// 经 HTTP 代理发送的请求行使用绝对形式（RFC 9110 §7.1）。
    fn absolute_uri(&self) -> String {
        format!("http://{}{}", self.authority, self.path)
    }
}

/// 回显端点里我们只保留两个非秘密标量。
struct EchoBody {
    exit_ip: Option<String>,
    region: Option<String>,
}

/// 检查用的临时引擎；`_process` 只负责保活，drop 即按进程组终止。
struct CheckEngine {
    _process: EngineProcess,
    api: Arc<GrpcXrayApi>,
}

/// 按需引擎槽：`Starting` 让并发的检查快速失败，而不是并行拉起第二个引擎。
enum CheckSlot {
    Empty,
    Starting,
    /// 引擎进程远大于另两个变体；装箱让槽位本身保持小尺寸。
    Ready(Box<CheckEngine>),
}

/// 检查回显端点；与 HTTP 宿主同一套环境变量（`docs/SECURITY.md` T-15 回环探测）。
const PROXY_CHECK_URL_ENV: &str = "MIEN_PROXY_CHECK_URL";
/// 单次检查预算（砂）；默认 10 秒，越界回落默认值。
const PROXY_CHECK_TIMEOUT_ENV: &str = "MIEN_PROXY_CHECK_TIMEOUT_SECS";
/// 回显响应读取上限。
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// 节点 TCP 预检的独立上限：不让不可达节点吃掉全部预算。
const MAX_REACH_TIMEOUT: Duration = Duration::from_secs(3);
/// 代理列表默认页大小（契约 `Limit` 默认值）。
const DEFAULT_PROXY_LIMIT: u32 = 50;
/// 代理列表页大小上限（契约 `Limit` 上限）。
const MAX_PROXY_LIMIT: u32 = 200;
/// 仓储单页上限；棱储层把 `limit` 收敛到 1..=100。
const PROXY_REPOSITORY_PAGE: u32 = 100;
/// 为过滤 `kind` 而连续读取的最大页数。
const MAX_FILTER_PAGES: usize = 20;

/// 进程内共享状态。
pub struct AppState {
    data_root: PathBuf,
    repository: SqliteProfileRepository,
    supervisor: Arc<RuntimeSupervisor>,
    manifest: CapabilityManifest,
    schema_version: u32,
    kernel_bin: Option<PathBuf>,
    xray_bin: PathBuf,
    xray_sha256: String,
    /// 共享引擎控制器与失败监听；首次代理启动时创建，宿主全程复用。
    engine: std::sync::OnceLock<Arc<GatewayAttach<GrpcXrayApi>>>,
    /// 共享引擎的管理 API 句柄；检查优先复用它，避免启动第二个引擎。
    engine_api: std::sync::OnceLock<Arc<GrpcXrayApi>>,
    /// 没有运行档案时检查按需启动的临时引擎；启动档案前释放。
    check_engine: std::sync::Mutex<CheckSlot>,
    /// 检查回显端点与预算；`None` 时检查按 `PROXY_ENGINE_NOT_READY` 失败关闭。
    check_url: Option<String>,
    check_timeout: Duration,
}

impl AppState {
    /// 按环境装配：`MIEN_DATA_ROOT` 或 `~/Library/Application Support/Mien`。
    ///
    /// # Errors
    /// 数据根不可写、迁移失败或能力清单无效。
    pub fn open() -> Result<Self, CoreError> {
        let root = default_data_root()?;
        let kernel = std::env::var_os("MIEN_KERNEL_BIN").map(PathBuf::from);
        Self::open_at_with_kernel(root, kernel)
    }

    /// 在指定数据根装配；`kernel_bin` 是显式验收用法，其余情况按安装目录解析。
    ///
    /// # Errors
    /// 目录不可写、数据库迁移失败或能力清单无效。
    pub fn open_at_with_kernel(
        data_root: impl Into<PathBuf>,
        kernel_bin: Option<PathBuf>,
    ) -> Result<Self, CoreError> {
        let data_root = data_root.into();
        std::fs::create_dir_all(&data_root).map_err(|_| CoreError::Storage)?;
        let pool = open_and_migrate(&data_root.join("mien.db"))?;
        let schema_version = mien_core::storage::current_version(&pool)?;
        let repository = SqliteProfileRepository::new(pool, &data_root)?;
        let supervisor = Arc::new(RuntimeSupervisor::new(&data_root));
        let manifest = load_pinned_manifest()?;
        let (xray_bin, xray_sha256) = xray_bin(&data_root);
        let check_url = std::env::var(PROXY_CHECK_URL_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let check_timeout = std::env::var(PROXY_CHECK_TIMEOUT_ENV)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|seconds| (1..=60).contains(seconds))
            .unwrap_or(10);
        Ok(Self {
            data_root,
            repository,
            supervisor,
            xray_bin,
            xray_sha256,
            engine: std::sync::OnceLock::new(),
            engine_api: std::sync::OnceLock::new(),
            check_engine: std::sync::Mutex::new(CheckSlot::Empty),
            check_url,
            check_timeout: Duration::from_secs(check_timeout),
            manifest,
            schema_version,
            kernel_bin,
        })
    }

    /// 替换检查回显端点与预算（验收与受限宿主使用）；返回 `self` 以链式组合。
    ///
    /// 集成测试作为独立 crate 编译，`cfg(test)` 覆盖不到这里。
    #[must_use]
    #[allow(dead_code)]
    pub fn with_proxy_check(mut self, url: Option<String>, timeout: Duration) -> Self {
        self.check_url = url
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.check_timeout = timeout.clamp(Duration::from_secs(1), Duration::from_secs(60));
        self
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// 清单锁定的内核版本；安装与测试都以它为准。集成测试作为独立 crate
    /// 编译，`cfg(test)` 覆盖不到这里。
    #[allow(dead_code)]
    pub fn manifest_kernel_version(&self) -> String {
        self.manifest.kernel_version.clone()
    }

    /// 清单声明的发布资产摘要；安装时比对它证明内核来自锁定的发布物。
    #[allow(dead_code)]
    pub fn manifest_asset_sha256(&self) -> String {
        self.manifest.sha256.clone()
    }

    /// 清单声明的平台标识（`macos-arm64` 等），与 `kernel_installs.platform` 同域。
    pub fn manifest_platform(&self) -> String {
        self.manifest.platform.clone()
    }

    /// 档案库连接池；命令层与集成测试读关系表时用它，不必暴露整个仓储。
    /// 集成测试作为独立 crate 编译，因此 `cfg(test)` 覆盖不到这里。
    #[allow(dead_code)]
    pub fn pool(&self) -> &mien_core::storage::profile::SqlitePool {
        self.repository.pool()
    }

    /// 运行时监督器；退出钩子与集成测试需要驱动同一实例。
    pub fn supervisor(&self) -> &Arc<RuntimeSupervisor> {
        &self.supervisor
    }

    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// 本次进程内记录的运行时事件，按发生顺序。控制台的活动页读它。
    pub fn runtime_events(&self) -> Vec<mien_core::runtime::RuntimeEvent> {
        self.supervisor.events()
    }

    /// 共享代理引擎是否已在本进程落地。
    ///
    /// 桌面端只在内核校验通过后才创建引擎；启动前失败必须为 `false`，
    /// 否则失败路径已经创建了入站、路由或出站引用。
    #[allow(dead_code)]
    pub fn proxy_engine_attached(&self) -> bool {
        self.engine.get().is_some()
    }

    /// 解析本次启动使用的内核；缺失时返回 `KERNEL_NOT_FOUND`。
    ///
    /// # Errors
    /// 可执行文件不存在或不可读。
    pub fn kernel_binary(&self, profile: &Profile) -> Result<KernelBinary, CoreError> {
        let path = self
            .kernel_candidates(profile)
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or_else(kernel_missing)?;
        let sha256 = mien_core::kernel::registry::binary_sha256(&path)?;
        Ok(KernelBinary { path, sha256 })
    }

    /// 登记一次内核安装：解包目录已存在、资产摘要与清单一致。
    ///
    /// 这是 `docs/DATABASE-SCHEMA.md` 里 `kernel_installs` 的第一半：
    /// `asset_sha256` 证明这份内核来自锁定的发布资产。解包后的可执行文件摘要
    /// 由 [`Self::record_kernel_executable`] 单独写入，因为解包是另一步。
    ///
    /// # Errors
    ///
    /// 资产摘要与清单不符、可执行文件缺失，或写库失败。
    pub async fn install_kernel(
        &self,
        version: &str,
        executable: &Path,
        asset_sha256: &str,
    ) -> Result<mien_core::kernel::installs::KernelInstallRecord, CoreError> {
        // 资产摘要必须与清单一致：否则"安装"只是把一个任意文件记成可信。
        if !asset_sha256.eq_ignore_ascii_case(&self.manifest.sha256) {
            return Err(CoreError::validation(
                ErrorCode::KernelChecksumMismatch,
                "source asset digest does not match the pinned manifest",
            ));
        }
        if !executable.is_file() {
            return Err(kernel_missing());
        }
        let install = mien_core::kernel::installs::KernelInstallRecord {
            version: version.to_owned(),
            platform: self.manifest.platform.clone(),
            path: executable.display().to_string(),
            asset_sha256: asset_sha256.to_ascii_lowercase(),
            // 解包与摘要记录是下一步；这里留空让"已登记但未解包"可见。
            binary_sha256: None,
            manifest_json: mien_core::kernel::installs::manifest_json(&self.manifest)?,
            active: true,
            installed_at: mien_core::storage::now_utc(),
        };
        mien_core::kernel::installs::record(self.repository.pool(), &install).await?;
        Ok(install)
    }

    /// 记录解包后可执行文件的摘要；运行时校验只比对这个值。
    ///
    /// # Errors
    ///
    /// 尚未登记安装，或写库失败。
    pub async fn record_kernel_executable(
        &self,
        version: &str,
        executable: &Path,
    ) -> Result<mien_core::kernel::installs::KernelInstallRecord, CoreError> {
        if !executable.is_file() {
            return Err(kernel_missing());
        }
        let sha256 = mien_core::kernel::registry::binary_sha256(executable)?;
        mien_core::kernel::installs::set_binary_sha256(
            self.repository.pool(),
            version,
            &self.manifest.platform,
            &sha256,
        )
        .await?;
        mien_core::kernel::installs::lookup(
            self.repository.pool(),
            version,
            &self.manifest.platform,
        )
        .await?
        .ok_or_else(|| {
            CoreError::validation(
                ErrorCode::KernelChecksumMismatch,
                "kernel has no install record",
            )
        })
    }

    /// 切换新档案默认内核（`UI-012` 的切换确认落到这里）。
    ///
    /// 只改 `active` 标记，不动任何档案绑定：绑定只能经 `migrate-kernel` 逐个迁移。
    ///
    /// # Errors
    ///
    /// 该版本在当前平台没有安装记录，或写库失败。
    pub async fn activate_kernel(
        &self,
        version: &str,
    ) -> Result<mien_core::kernel::installs::KernelInstallRecord, CoreError> {
        let pool = self.repository.pool();
        let platform = self.manifest.platform.as_str();
        let record = mien_core::kernel::installs::lookup(pool, version, platform)
            .await?
            .ok_or_else(|| {
                CoreError::validation(
                    ErrorCode::KernelVersionNotFound,
                    format!("kernel {version} is not installed for {platform}"),
                )
            })?;
        let activated = mien_core::kernel::installs::KernelInstallRecord {
            active: true,
            ..record
        };
        mien_core::kernel::installs::record(pool, &activated).await?;
        Ok(activated)
    }

    fn kernel_candidates(&self, profile: &Profile) -> Vec<PathBuf> {
        if let Some(path) = &self.kernel_bin {
            return vec![path.clone()];
        }
        let mut versions: Vec<String> = Vec::new();
        for version in [&profile.kernel_version, &self.manifest.kernel_version] {
            for candidate in [version.clone(), major_version(version)] {
                if !candidate.is_empty() && !versions.contains(&candidate) {
                    versions.push(candidate);
                }
            }
        }
        let mut candidates = Vec::new();
        for version in versions {
            for name in KERNEL_NAMES {
                candidates.push(
                    self.data_root
                        .join("kernels")
                        .join(&version)
                        .join(platform_triplet())
                        .join(name),
                );
            }
        }
        candidates
    }

    fn profile_id(id: &str) -> ProfileId {
        ProfileId::from_string(id)
    }

    /// 档案列表；`status` 为空时列出全部生命周期状态。
    ///
    /// # Errors
    /// 存储不可读。
    pub async fn list_profiles(&self, query: ProfileQuery) -> Result<ProfileListView, CoreError> {
        let page: ProfilePage = self.repository.list(query).await?;
        Ok(ProfileListView {
            items: {
                let ids: Vec<String> = page.items.iter().map(|p| p.id.0.clone()).collect();
                let related =
                    mien_core::storage::profile::relations_for(self.repository.pool(), &ids)
                        .await?;
                page.items
                    .into_iter()
                    .map(|p| {
                        let (group_id, tags) = related.get(&p.id.0).cloned().unwrap_or_default();
                        self.build_view(p, group_id, tags)
                    })
                    .collect()
            },
            next_cursor: page.next_cursor,
        })
    }

    /// 单个档案。
    ///
    /// # Errors
    /// 不存在时返回 `PROFILE_NOT_FOUND`。
    pub async fn get_profile(&self, id: &str) -> Result<ProfileView, CoreError> {
        let profile = self.repository.get(&Self::profile_id(id)).await?;
        self.view(profile).await
    }

    /// 创建档案；缺省指纹取 macOS 新规格。
    ///
    /// # Errors
    /// 名称为空/过长、指纹输入无效或存储繁忙。
    pub async fn create_profile(
        &self,
        input: CreateProfileInput,
    ) -> Result<ProfileView, CoreError> {
        let fingerprint = match input.fingerprint {
            Some(fingerprint) => fingerprint.into_spec(None)?,
            None => FingerprintSpec::host_aligned()?,
        };
        let create = CreateProfile {
            name: input.name,
            fingerprint,
            start_url: input.start_url.clone(),
            proxy_id: input.proxy_id.clone(),
            notes: input.notes,
            kernel_version: input
                .kernel_version
                .clone()
                .unwrap_or_else(|| self.manifest.kernel_version.clone()),
            mode: input.mode.unwrap_or_default(),
            // 创建时给定的自动化开关必须原样落库：硬编码 false 会让用户勾选后
            // 永远拿不到 CDP 端口，PRD-ACC-001 的"访问探针页"因此无法完成。
            automation_api: input.automation_api.unwrap_or(false),
        };
        let profile = self.repository.create(create).await?;
        // 分组与标签在关系表里；写失败时不留下半成品档案。
        if let Err(error) = mien_core::storage::profile::write_relations(
            self.repository.pool(),
            &profile.id.0,
            input.group_id.as_deref(),
            &input.tags,
        )
        .await
        {
            let _ = self.repository.soft_delete(&profile.id).await;
            let _ = self.repository.purge(&profile.id).await;
            return Err(error);
        }
        let profile = self.repository.get(&profile.id).await?;
        self.view(profile).await
    }

    /// 复制档案：新种子、新数据目录。`copy_fingerprint` 为真时复制画像，
    /// 但种子仍然更换——PRD-FR-003 要求复制品不能与原件共享派生特征。
    ///
    /// # Errors
    ///
    /// 源档案不存在或已删除、指纹生成失败、写库失败。
    pub async fn duplicate_profile(
        &self,
        id: &str,
        copy_fingerprint: bool,
    ) -> Result<ProfileView, CoreError> {
        let copy = self
            .repository
            .copy(
                &Self::profile_id(id),
                mien_core::domain::profile::CopyOptions {
                    copy_fingerprint,
                    copy_proxy: false,
                },
            )
            .await?;
        self.view(copy).await
    }

    /// 归档档案；运行中的档案必须先停止。
    ///
    /// # Errors
    ///
    /// 不存在、仍在运行，或写库失败。
    pub async fn archive_profile(&self, id: &str) -> Result<ProfileView, CoreError> {
        let profile_id = Self::profile_id(id);
        if self
            .supervisor
            .state(&runtime_id(&profile_id.0))
            .is_some_and(|snapshot| {
                matches!(
                    snapshot.state,
                    RuntimeState::Starting | RuntimeState::Running | RuntimeState::Stopping
                )
            })
        {
            return Err(CoreError::validation(
                ErrorCode::RuntimeConflict,
                "a running profile must be stopped before archiving",
            ));
        }
        let profile = self.repository.archive(&profile_id).await?;
        self.view(profile).await
    }

    /// 从归档恢复为 active。
    ///
    /// # Errors
    ///
    /// 不存在、状态不是 archived，或写库失败。
    pub async fn restore_profile(&self, id: &str) -> Result<ProfileView, CoreError> {
        let profile = self.repository.restore(&Self::profile_id(id)).await?;
        self.view(profile).await
    }

    /// 删除档案：先软删除（数据目录进回收站），再尝试 purge。
    ///
    /// 两步分开是为了 PRD-FR-004 的可恢复性：purge 失败时档案停在 `deleted`
    /// 并记录 `deletion_error`，用户仍可重试，数据目录也还在。
    ///
    /// # Errors
    ///
    /// 不存在、仍在运行，或软删除失败。
    pub async fn delete_profile(&self, id: &str) -> Result<ProfileView, CoreError> {
        let profile_id = Self::profile_id(id);
        if self
            .supervisor
            .state(&runtime_id(&profile_id.0))
            .is_some_and(|snapshot| {
                matches!(
                    snapshot.state,
                    RuntimeState::Starting | RuntimeState::Running | RuntimeState::Stopping
                )
            })
        {
            return Err(CoreError::validation(
                ErrorCode::RuntimeConflict,
                "a running profile must be stopped before deleting",
            ));
        }
        let deleted = self.repository.soft_delete(&profile_id).await?;
        // purge 成功时行已经没了，只能返回软删除那一刻的快照；失败时行还在，
        // 重新读一次拿到 `deletion_error`。两种情况对调用方都是"已删除"。
        if self.repository.purge(&profile_id).await.is_ok() {
            return self.view(deleted).await;
        }
        let profile = self.repository.get(&profile_id).await?;
        self.view(profile).await
    }

    /// 更新档案；给出的指纹沿用已存 seed。
    ///
    /// # Errors
    /// 不存在、已删除或字段校验失败。
    pub async fn update_profile(
        &self,
        id: &str,
        input: UpdateProfileInput,
    ) -> Result<ProfileView, CoreError> {
        let profile_id = Self::profile_id(id);
        let current = self.repository.get(&profile_id).await?;
        // 桌面端也要走带确认的判定：否则 UI 上关掉 WebRTC 保护会被这里静默拒绝，
        // 而用户已经勾选了确认。
        let fingerprint = match input.fingerprint {
            Some(fingerprint) => {
                let (spec, acknowledged) = fingerprint.into_spec_acknowledged(
                    Some(current.fingerprint.seed),
                    input.acknowledge_non_proxied_udp_disable.unwrap_or(false),
                )?;
                if let Some(acknowledged) = acknowledged {
                    if !acknowledged.is_empty() {
                        // 桌面端没有审计表；至少留下结构化痕迹，而不是静默放行。
                        tracing::warn!(
                            profile_id = %current.id.0,
                            action = mien_core::fingerprint::NetworkDowngrade::AUDIT_ACTION,
                            non_proxied_udp_disabled = acknowledged.non_proxied_udp_disabled,
                            "network protection downgrade acknowledged"
                        );
                    }
                }
                Some(spec)
            }
            None => None,
        };
        let patch = ProfilePatch {
            name: input.name,
            notes: input.notes,
            fingerprint,
            start_url: input.start_url,
            kernel_version: None,
            mode: input.mode,
            automation_api: input.automation_api,
        };
        // 本体、代理绑定与分组标签一次提交：分开写时任何一步失败都会留下
        // 半更新状态，用户看到的是互不一致的字段。
        let profile = mien_core::storage::profile::update_atomic(
            self.repository.pool(),
            &profile_id.0,
            patch,
            input.proxy_id.as_ref().map(|value| value.as_deref()),
            input.group_id.as_ref().map(|value| value.as_deref()),
            input.tags.as_deref(),
        )
        .await?;
        self.view(profile).await
    }

    /// 导出档案为带 schema 版本的 JSON（`ProfileExportEnvelope`）。
    ///
    /// `ids` 为空表示导出全部未删除（active + archived）档案。明文与加密导出都
    /// 不含代理凭据：绑定代理时只写非秘密 `options` 与 `credential_fields` 名称。
    ///
    /// # Errors
    /// 档案不存在、代理行不可解密、口令与格式不匹配或序列化失败。
    pub async fn export_profiles(
        &self,
        ids: Vec<String>,
        format: mien_core::storage::profile::export::Format,
        passphrase: Option<mien_core::storage::profile::export::Passphrase>,
    ) -> Result<mien_core::storage::profile::export::Envelope, CoreError> {
        use mien_core::storage::profile::export;
        let profiles = if ids.is_empty() {
            self.all_profiles().await?
        } else {
            let mut profiles = Vec::with_capacity(ids.len());
            for id in &ids {
                profiles.push(self.repository.get(&Self::profile_id(id)).await?);
            }
            profiles
        };
        let key = MasterKey::load(&self.data_root).ok();
        let document = export::export_document(
            self.repository.pool(),
            key.as_ref(),
            &profiles,
            &mien_core::storage::now_utc(),
        )
        .await?;
        export::envelope(&document, format, passphrase.as_ref())
    }

    /// 导入 `profiles_export` 产物（envelope、明文文档或加密容器字符串）。
    ///
    /// 每个导入项都分配新 ULID，`source_profile_id` 只用于冲突判定，永远不复用为
    /// 新档案 ID，也不会覆盖同名档案。`conflict_strategy=abort` 在任何写入前失败。
    /// 导入保留原 seed：使用相同内核与规格时指纹相同，凭据必须重新输入。
    ///
    /// # Errors
    /// 载荷不符合 schema、口令错误、冲突（`abort`）、存储或目录清理失败。
    pub async fn import_profiles(
        &self,
        payload: Value,
        passphrase: Option<mien_core::storage::profile::export::Passphrase>,
        conflict_strategy: Option<String>,
    ) -> Result<ImportResultView, CoreError> {
        use mien_core::storage::profile::{ConflictStrategy, ImportBatch, export};
        let document = export::decode(&payload, passphrase.as_ref())?;
        let strategy = match conflict_strategy.as_deref() {
            None | Some("new_id") => ConflictStrategy::NewId,
            Some("abort") => ConflictStrategy::Abort,
            Some(other) => {
                return Err(CoreError::validation(
                    ErrorCode::ValidationFailed,
                    format!("conflict_strategy must be new_id or abort, got `{other}`"),
                ));
            }
        };
        let pool = self.repository.pool();
        let source_ids: Vec<String> = document
            .profiles
            .iter()
            .map(|profile| profile.source_profile_id.clone())
            .collect();
        let conflicts =
            mien_core::storage::profile::find_import_conflicts(pool, &source_ids).await?;
        if strategy == ConflictStrategy::Abort && !conflicts.is_empty() {
            return Err(CoreError::ProfileImportConflict);
        }
        let inputs = export::import_inputs(&document)?;
        let key = MasterKey::load(&self.data_root).ok();
        let request_id = ProfileId::new().0;
        let imported = mien_core::storage::profile::insert_batch(
            pool,
            ImportBatch {
                request_id: &request_id,
                data_root: &self.data_root,
                master_key: key.as_ref(),
                strategy,
                profiles: inputs,
            },
        )
        .await?;
        let items = imported
            .into_iter()
            .enumerate()
            .map(|(index, imported)| ImportItemView {
                index,
                status: "imported",
                profile: self.build_view(imported.profile, imported.group_id, imported.tags),
                errors: Vec::new(),
            })
            .collect();
        Ok(ImportResultView { items })
    }

    /// 未删除档案（active + archived）；导出没有显式 ID 时使用。
    async fn all_profiles(&self) -> Result<Vec<Profile>, CoreError> {
        let mut profiles = Vec::new();
        for status in [ProfileStatus::Active, ProfileStatus::Archived] {
            let mut cursor = None;
            loop {
                let page = self
                    .repository
                    .list(ProfileQuery {
                        cursor: cursor.clone(),
                        limit: Some(100),
                        search: None,
                        status: Some(status),
                    })
                    .await?;
                profiles.extend(page.items);
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
        }
        Ok(profiles)
    }

    /// 启动档案：direct 模式直接进入 `StartProfile`；代理绑定在引擎落地前 fail-closed。
    ///
    /// # Errors
    /// `PROXY_ENGINE_NOT_READY`（有绑定无引擎）、`KERNEL_NOT_FOUND`（内核缺失）、
    /// 指纹/内核准入失败、未确认的跨系统画像（`FINGERPRINT_INVALID`）或进程无法启动。
    ///
    /// `confirm_cross_system` 是启动输入（`REQ-FP-008`）：画像平台与宿主不同时，
    /// 只有调用方显式确认才启动；宿主对齐的画像忽略它。
    pub async fn start_runtime(
        &self,
        id: &str,
        confirm_cross_system: bool,
    ) -> Result<RuntimeStartView, CoreError> {
        let profile = self.repository.get(&Self::profile_id(id)).await?;
        // The proxy gate runs before kernel resolution: a binding without usable
        // credentials must fail closed as `PROXY_ENGINE_NOT_READY`, not as a
        // missing kernel, so the UI names the actual blocker.
        let spec = match &profile.proxy_id {
            Some(proxy_id) => Some(self.proxy_spec(proxy_id).await?),
            None => None,
        };
        let kernel = self.kernel_binary(&profile)?;
        // 内核校验：磁盘上的字节必须与安装记录一致。没有记录就拒绝——未登记的
        // 二进制无法证明来自某个发布物，放行它等于放行任意可执行文件。
        mien_core::kernel::installs::verify(
            self.repository.pool(),
            &profile.kernel_version,
            &self.manifest.platform,
            &kernel.sha256,
        )
        .await?;
        let runtime_id = runtime_id(&profile.id.0);
        let started = match &profile.proxy_id {
            Some(_) => {
                let spec = spec.ok_or_else(|| {
                    CoreError::validation(
                        ErrorCode::ProxyEngineNotReady,
                        "the profile requires a proxy engine binding",
                    )
                })?;
                // One engine per host: the first proxy start owns the slot.
                if self.engine.get().is_none() {
                    // 检查用的临时引擎先让位，保证一个宿主只有一个引擎。
                    self.release_check_engine();
                    let mut engine =
                        EngineProcess::start(&self.xray_bin, &self.xray_sha256).await?;
                    let api = engine.api();
                    let attach = GatewayAttach::new(
                        Arc::new(EngineController::with_fallback(engine.api(), false)),
                        spec,
                    );
                    attach.register_engine(EngineBinary {
                        path: self.xray_bin.clone(),
                        sha256: self.xray_sha256.clone(),
                    });
                    let request =
                        self.start_request(&profile, &kernel, Some(&attach), confirm_cross_system);
                    match request.start(&self.supervisor, &runtime_id).await {
                        Ok(started) => {
                            let _ = self.engine.set(Arc::new(attach));
                            let _ = self.engine_api.set(api);
                            started
                        }
                        Err(error) => {
                            let _ = engine.stop(std::time::Duration::from_secs(1)).await;
                            return Err(error);
                        }
                    }
                } else {
                    let Some(attach) = self.engine.get() else {
                        return Err(CoreError::validation(
                            ErrorCode::ProxyEngineNotReady,
                            "shared proxy engine is not ready",
                        ));
                    };
                    let request = self.start_request(
                        &profile,
                        &kernel,
                        Some(attach.as_ref()),
                        confirm_cross_system,
                    );
                    request.start(&self.supervisor, &runtime_id).await?
                }
            }
            None => {
                let request = self.start_request(&profile, &kernel, None, confirm_cross_system);
                request.start(&self.supervisor, &runtime_id).await?
            }
        };
        Ok(RuntimeStartView {
            runtime_id: started.snapshot.runtime_id,
            state: started.snapshot.state,
            mode: started.mode,
            isolation: started.snapshot.isolation,
            reduced_assurance: started.snapshot.reduced_assurance,
            ua_scope: started.ua_scope,
            disclosures: started.disclosures,
        })
    }

    /// 停止档案运行时；未启动时是幂等的 `stopped`。
    ///
    /// # Errors
    /// 档案不存在或进程组无法终止。
    pub async fn stop_runtime(&self, id: &str) -> Result<RuntimeStatusView, CoreError> {
        let profile = self.repository.get(&Self::profile_id(id)).await?;
        let runtime_id = runtime_id(&profile.id.0);
        if self.supervisor.state(&runtime_id).is_none() {
            return Ok(RuntimeStatusView::stopped());
        }
        let snapshot = self.supervisor.stop(&runtime_id).await?;
        Ok(RuntimeStatusView::from_snapshot(&snapshot))
    }

    /// 运行时状态；未启动过的档案返回 `stopped` / `unknown`，从不虚报隔离结论。
    ///
    /// # Errors
    /// 档案不存在。
    pub async fn runtime_status(&self, id: &str) -> Result<RuntimeStatusView, CoreError> {
        let profile = self.repository.get(&Self::profile_id(id)).await?;
        let runtime_id = runtime_id(&profile.id.0);
        Ok(match self.supervisor.state(&runtime_id) {
            Some(snapshot) => RuntimeStatusView::from_snapshot(&snapshot),
            None => RuntimeStatusView::stopped(),
        })
    }

    /// 审计事件一页（`UI-013`）：复用核心的筛选与游标，与 HTTP 端点同源。
    ///
    /// 筛选字段名与契约一致：`event_type` / `profile_id` / `action` / `from` / `to`。
    pub async fn audit_events(
        &self,
        filter: mien_core::storage::audit::AuditFilter,
        cursor: Option<mien_core::storage::audit::AuditCursor>,
        limit: u32,
    ) -> Result<mien_core::storage::audit::AuditPage, CoreError> {
        // `has_more` 必须回到调用方：界面要据此决定是否给「加载更多」，
        // 丢掉它就只能靠"这一页是否刚好装满"去猜，最后一页会多给一次按钮。
        mien_core::storage::audit::list(self.pool(), &filter, cursor.as_ref(), limit.clamp(1, 200))
            .await
    }

    /// 档案的有界、脱敏日志尾部（`RT-025` / `UI-021`）。
    ///
    /// 与 HTTP 端点同源：先看进程内尾部，再退回 `logs/` 下的轮转文件。
    /// 两处都为空时返回 `NotFound`，由调用方映射成 `RUNTIME_NOT_FOUND`。
    pub async fn profile_logs(
        &self,
        id: &str,
        limit: Option<usize>,
    ) -> Result<LogTailView, CoreError> {
        let limit = limit.unwrap_or(200).clamp(1, 1000);
        let profile = self.repository.get(&Self::profile_id(id)).await?;
        let runtime_id = runtime_id(&profile.id.0);
        let mut lines = self
            .supervisor
            .logs_tail(&runtime_id, limit)
            .unwrap_or_default();
        if lines.is_empty() {
            let dir = self
                .data_root
                .join("profiles")
                .join(&profile.id.0)
                .join("logs");
            lines = mien_core::runtime::logs::RuntimeLogs::tail_from_dir(&dir, limit)
                .map_err(|_| CoreError::Storage)?;
        }
        if lines.is_empty() {
            return Err(CoreError::NotFound);
        }
        let truncated = lines.len() >= limit;
        Ok(LogTailView {
            lines,
            limit,
            truncated,
        })
    }

    /// 控制面启动对账：终止可归属的残留内核，报告未能归属的端口租约。
    ///
    /// 必须在接受任何启动请求之前调用；数据库状态写入留给代理网关阶段，
    /// 这里只返回分类结果供宿主记录。
    ///
    /// # Errors
    /// 数据根不可读。
    pub async fn reconcile(&self) -> Result<Vec<RuntimeSnapshot>, CoreError> {
        self.supervisor.reconcile().await
    }

    /// 启动请求装配；`proxy` 为代理档案的网关适配器。
    ///
    /// `confirm_cross_system` 是启动输入：只有调用方明确代表用户确认了跨系统
    /// 画像才为真（`REQ-FP-008`）。
    fn start_request<'a>(
        &'a self,
        profile: &'a Profile,
        kernel: &'a KernelBinary,
        proxy: Option<&'a dyn mien_core::runtime::ProxyAttach>,
        confirm_cross_system: bool,
    ) -> StartProfile<'a> {
        StartProfile {
            profile,
            binary: kernel.path.clone(),
            binary_sha256: kernel.sha256.clone(),
            manifest: &self.manifest,
            data_root: self.data_root.clone(),
            sandbox_kind: self.manifest.sandbox_kind.clone(),
            // 桌面端没有无沙箱例外：无法确认 seatbelt/restricted-token 就拒绝启动，
            // `sandbox_kind=none` 同样拒绝（REQ-FP-019 / REQ-RUNTIME-014）。
            sandbox: SandboxGate::desktop(),
            proxy,
            stop_timeout: std::time::Duration::from_secs(5),
            restart: restart_policy(),
            persona_confirmed: confirm_cross_system,
        }
    }

    /// 代理仓储；凭据加密需要主密钥，缺失时按引擎未就绪拒绝而不是明文降级。
    ///
    /// # Errors
    ///
    /// 主密钥不可用时返回 `PROXY_ENGINE_NOT_READY`。
    fn proxy_repository(&self) -> Result<SqliteProxyRepository, CoreError> {
        let key = MasterKey::load(&self.data_root).map_err(|_| {
            CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "the master key is not available for proxy credentials",
            )
        })?;
        let key_bytes: [u8; 32] = key.as_bytes().try_into().map_err(|_| CoreError::Storage)?;
        Ok(SqliteProxyRepository::new(
            self.repository.pool().clone(),
            MasterKey::from_bytes(key_bytes),
        ))
    }

    /// 列出代理；`kind` 过滤走仓储分页，凭据只回显字段名。
    ///
    /// 仓储没有 `kind` 条件，因此按页读取后过滤；过滤后不足一页时继续读取，
    /// 命中页数上限时保留 `next_cursor` 由调用方续读（与 HTTP 宿主一致）。
    ///
    /// # Errors
    /// 主密钥不可用、`limit` 越界或读库失败。
    pub async fn list_proxies(
        &self,
        limit: Option<u32>,
        cursor: Option<String>,
        kind: Option<ProxyKind>,
    ) -> Result<ProxyPage, CoreError> {
        let limit = limit.unwrap_or(DEFAULT_PROXY_LIMIT);
        if !(1..=MAX_PROXY_LIMIT).contains(&limit) {
            return Err(CoreError::validation(
                ErrorCode::ValidationFailed,
                "limit must be an integer between 1 and 200",
            ));
        }
        let repository = self.proxy_repository()?;
        let mut cursor = cursor.filter(|value| !value.is_empty());
        let mut items: Vec<ProxyView> = Vec::new();
        for _ in 0..MAX_FILTER_PAGES {
            let page = repository
                .list(Some(PROXY_REPOSITORY_PAGE), cursor.clone())
                .await?;
            for view in page.items {
                if kind.is_none_or(|kind| view.kind == kind) {
                    items.push(view);
                }
                if items.len() as u32 == limit {
                    return Ok(ProxyPage {
                        items,
                        next_cursor: None,
                    });
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => {
                    return Ok(ProxyPage {
                        items,
                        next_cursor: None,
                    });
                }
            }
        }
        // 扫描上限：剩下的交给调用方用游标继续，而不是一次读完整个库。
        let next_cursor = items.last().map(|view| view.id.0.clone());
        Ok(ProxyPage { items, next_cursor })
    }

    /// 创建代理。凭据在这里加密写库，调用方拿到的视图只有 `credential_set`。
    ///
    /// # Errors
    ///
    /// 名称为空、凭据字段不合法、主密钥不可用或写库失败。
    pub async fn create_proxy(&self, input: ProxyInput) -> Result<ProxyView, CoreError> {
        let repository = self.proxy_repository()?;
        repository.create(input).await
    }

    /// 读取单个代理。
    ///
    /// # Errors
    ///
    /// 不存在时返回 `PROXY_NOT_FOUND`。
    pub async fn get_proxy(&self, id: &str) -> Result<ProxyView, CoreError> {
        let repository = self.proxy_repository()?;
        repository.get(&ProxyId(id.to_owned())).await
    }

    /// 更新代理；凭据整体替换，不合并。
    ///
    /// # Errors
    ///
    /// 不存在或写库失败。
    pub async fn update_proxy(&self, id: &str, patch: ProxyPatch) -> Result<ProxyView, CoreError> {
        let repository = self.proxy_repository()?;
        repository.update(&ProxyId(id.to_owned()), patch).await
    }

    /// 删除代理。绑定该代理的档案会因外键置空转成直连。
    ///
    /// # Errors
    ///
    /// 不存在或写库失败。
    pub async fn delete_proxy(&self, id: &str) -> Result<(), CoreError> {
        let repository = self.proxy_repository()?;
        repository.delete(&ProxyId(id.to_owned())).await?;
        Ok(())
    }

    /// 解析一条分享链接为草稿并保存为代理行；不联网、不启动。
    ///
    /// 名称取链接片段（`#name`）的百分号解码结果，缺失时用 `<kind> <host>`；
    /// 凭据只进加密列，返回值与草稿一样只带字段名。
    ///
    /// # Errors
    /// 链接为空/过长/协议不支持/参数非法（`PROXY_CONFIG_INVALID`）、
    /// 主密钥不可用或写库失败。
    pub async fn import_proxy_link(&self, link: &str) -> Result<ProxyDraftResponse, CoreError> {
        let draft = parse_share_link(link)?;
        Ok(ProxyDraftResponse::new(
            Self::draft_name(link, &draft),
            &draft,
        ))
    }

    /// 草稿名称：优先链接片段，退化到 `<kind> <host>:<port>`；均不含凭据。
    fn draft_name(link: &str, draft: &ProxyDraft) -> String {
        let fragment = link
            .split_once('#')
            .map(|(_, fragment)| fragment)
            .map(percent_decode_lossy)
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        let name = fragment.unwrap_or_else(|| {
            format!(
                "{} {}:{}",
                draft.kind().as_str(),
                draft.server(),
                draft.port()
            )
        });
        // 仓储限制 1..=120 字符；切在字符边界上，不产生半个 UTF-8 序列。
        name.chars().take(120).collect()
    }

    /// 代理配置 → 出站规格。只接受真实记录与真实凭据，任何一步缺失都失败关闭。
    ///
    /// # Errors
    /// 主密钥缺失、代理不存在或凭据缺失时返回相应错误码；绝不构造占位节点。
    async fn proxy_spec(&self, proxy_id: &str) -> Result<OutboundSpec, CoreError> {
        let repository = self.proxy_repository()?;
        let id = ProxyId(proxy_id.to_owned());
        let view = repository.get(&id).await?;
        let secret = repository.load_secret(&id).await?;
        let config = ProxyConfig {
            protocol: protocol_for(view.kind)?,
            server: view.server,
            port: view.port,
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: secret
                .options
                .iter()
                .filter_map(|(name, value)| {
                    value.as_str().map(|text| (name.clone(), text.to_owned()))
                })
                .collect(),
            credentials: Credentials {
                values: secret.credentials.clone(),
            },
        };
        let key = MasterKey::load(&self.data_root).map_err(|_| {
            CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "the master key is not available for proxy credentials",
            )
        })?;
        build_outbound(&config, key.as_bytes())
    }

    /// 通过共享引擎检查一条已保存代理。
    ///
    /// 节点与网络失败不 panic、不改写成控制面错误：返回 `ok=false` +
    /// `error_code`。控制面失败（代理不存在、引擎未就绪、回显端点未配置）才是 `Err`。
    ///
    /// 结果只回到调用方；`proxies.last_check_json` 的写入属于控制面持久化，桌面宿主
    /// 没有 `sqlx` 依赖，本次不在这里落库（`ProxyView.last_check` 仍由库内行读回）。
    ///
    /// # Errors
    /// 代理不存在、主密钥缺失、引擎不可用或回显端点未配置。
    pub async fn check_proxy(&self, id: &str) -> Result<ProxyCheck, CoreError> {
        let repository = self.proxy_repository()?;
        let proxy_id = ProxyId(id.to_owned());
        let view = repository.get(&proxy_id).await?;
        let secret = repository.load_secret(&proxy_id).await?;
        let spec = outbound_spec(&self.data_root, &view, &secret)?;
        // 端点解析放在节点预检之后：节点不可达时根本用不到回显端点，先要它
        // 只会把"节点连不上"误报成"控制面未配置"。
        let check = match self.probe_echo_target() {
            Ok(target) => self.run_check(&view, &spec, &target).await?,
            Err(error) => {
                // 端点缺失是控制面问题；只有节点可达时才该报它。
                let reachable = resolve_node(&view.server, view.port)
                    .map_err(ProxyCheck::failure)
                    .and_then(|addresses| {
                        reach_node(&addresses, self.check_timeout).map_err(ProxyCheck::failure)
                    });
                match reachable {
                    Ok(()) => return Err(error),
                    Err(failure) => failure,
                }
            }
        };
        // 检查结果要落库：否则 UI 只能显示"从未检查"，失败结果也丢了。
        let encoded = serde_json::to_value(&check).map_err(|_| CoreError::Storage)?;
        mien_core::storage::proxy::record_check(self.repository.pool(), &proxy_id, &encoded)
            .await?;
        Ok(check)
    }

    /// 解析回显端点；配置缺失或非法时返回控制面错误。
    ///
    /// # Errors
    ///
    /// 未配置端点或不是合法 `http://` URL。
    fn probe_echo_target(&self) -> Result<ProbeTarget, CoreError> {
        ProbeTarget::parse(&echo_endpoint(self.check_url.as_deref())?).ok_or_else(|| {
            CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "the proxy check echo endpoint is not a valid http:// URL",
            )
        })
    }

    /// 一次检查的临时资源 + 两段式探测；控制面错误与节点失败在此分离。
    async fn run_check(
        &self,
        view: &ProxyView,
        spec: &OutboundSpec,
        target: &ProbeTarget,
    ) -> Result<ProxyCheck, CoreError> {
        let timeout = self.check_timeout;
        // 节点可达性先于引擎：不可达节点根本不需要引擎，检查也就不必为它拉起或
        // 复用引擎。这一顺序也让“引擎未就绪”只在真的要用引擎时才上报。
        let addresses = match resolve_node(&view.server, view.port) {
            Ok(addresses) => addresses,
            Err(failure) => return Ok(ProxyCheck::failure(failure)),
        };
        if let Err(failure) = reach_node(&addresses, timeout) {
            return Ok(ProxyCheck::failure(failure));
        }
        let engine = self.check_engine().await?;
        let api = Arc::clone(&engine.api);
        let check_id = ProxyId::new().0;
        let inbound_tag = format!("chk:{check_id}:in");
        let rule_tag = format!("chk:{check_id}:rule");
        let outbound_tag = format!("chk:{check_id}:out");
        let port = free_loopback_port()?;
        let prepared = prepare_check(
            api.as_ref(),
            &inbound_tag,
            &outbound_tag,
            &rule_tag,
            port,
            spec,
        );
        if let Err(error) = prepared {
            cleanup_check(api.as_ref(), &inbound_tag, &outbound_tag, &rule_tag);
            return Err(error);
        }

        let started = Instant::now();
        let outcome = probe_detached(target.clone(), port, timeout).await;
        let latency_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        // 无论成功、失败还是提前返回，都在同一栈帧内回收三项临时资源。
        cleanup_check(api.as_ref(), &inbound_tag, &outbound_tag, &rule_tag);

        Ok(match outcome {
            Ok(response) if (200..500).contains(&response.status) => {
                let (exit_ip, region) = response
                    .echo
                    .map_or((None, None), |echo| (echo.exit_ip, echo.region));
                ProxyCheck::success(latency_ms, exit_ip, region)
            }
            // 引擎把出站失败折叠成空的 5xx；回显端点自身不会这样回复。
            Ok(_) => ProxyCheck::failure(CheckFailure::ConnectionFailed),
            Err(failure) => ProxyCheck::failure(failure),
        })
    }

    /// 检查用的引擎：优先复用已启动的共享引擎，否则按需拉起一个临时引擎。
    ///
    /// # Errors
    /// 引擎二进制缺失/摘要不符/启动失败（`PROXY_ENGINE_*`），或并发的启动正在进行。
    async fn check_engine(&self) -> Result<Arc<CheckEngineHandle>, CoreError> {
        if let Some(api) = self.engine_api.get() {
            return Ok(Arc::new(CheckEngineHandle {
                api: Arc::clone(api),
            }));
        }
        // 先在一次短锁里判定槽位，再离开锁做 `await`：`MutexGuard` 不是 `Send`，
        // 跨 await 持有会让整个命令 future 失去 `Send`，Tauri 就拒绝注册它。
        let existing = {
            let mut slot = self.check_engine.lock().map_err(|_| CoreError::Storage)?;
            match &*slot {
                CheckSlot::Ready(engine) => Some(Some(Arc::new(CheckEngineHandle {
                    api: Arc::clone(&engine.api),
                }))),
                CheckSlot::Starting => Some(None),
                CheckSlot::Empty => {
                    *slot = CheckSlot::Starting;
                    None
                }
            }
        };
        match existing {
            Some(Some(handle)) => return Ok(handle),
            Some(None) => {
                return Err(CoreError::validation(
                    ErrorCode::ProxyEngineNotReady,
                    "another proxy check is starting the engine",
                ));
            }
            None => {}
        }
        let started = EngineProcess::start(&self.xray_bin, &self.xray_sha256).await;
        let mut slot = self.check_engine.lock().map_err(|_| CoreError::Storage)?;
        match started {
            Ok(process) => {
                let api = process.api();
                *slot = CheckSlot::Ready(Box::new(CheckEngine {
                    _process: process,
                    api: Arc::clone(&api),
                }));
                Ok(Arc::new(CheckEngineHandle { api }))
            }
            Err(error) => {
                *slot = CheckSlot::Empty;
                Err(error)
            }
        }
    }

    /// 释放按需检查引擎；启动真实运行前调用，保证一个宿主只有一个引擎。
    fn release_check_engine(&self) {
        if let Ok(mut slot) = self.check_engine.lock() {
            *slot = CheckSlot::Empty;
        }
    }

    async fn view(&self, profile: Profile) -> Result<ProfileView, CoreError> {
        let related = mien_core::storage::profile::relations_for(
            self.repository.pool(),
            std::slice::from_ref(&profile.id.0),
        )
        .await?;
        let (group_id, tags) = related.get(&profile.id.0).cloned().unwrap_or_default();
        Ok(self.build_view(profile, group_id, tags))
    }

    fn build_view(
        &self,
        profile: Profile,
        group_id: Option<String>,
        tags: Vec<String>,
    ) -> ProfileView {
        let direct = profile.proxy_id.is_none();
        let snapshot = self.supervisor.state(&runtime_id(&profile.id.0));
        let isolation = snapshot
            .as_ref()
            .map_or(Isolation::Unknown, |snapshot| snapshot.isolation);
        ProfileView {
            group_id,
            tags,
            reduced_assurance: mien_core::runtime::state::reduced_assurance(
                profile.mode,
                direct,
                isolation,
            ),
            limitations: {
                let mut limitations = self.manifest.limitations.clone();
                mien_core::fingerprint::PersonaAssurance::for_host(profile.fingerprint.platform)
                    .push_limitation(&mut limitations);
                limitations
            },
            profile,
            isolation,
            direct,
            runtime: snapshot.as_ref().map(RuntimeView::from),
        }
    }
}

/// `148.0.7778.215` → `148`；没有点号时原样返回。
fn major_version(version: &str) -> String {
    version
        .split('.')
        .next()
        .unwrap_or(version)
        .trim()
        .to_owned()
}

fn default_data_root() -> Result<PathBuf, CoreError> {
    if let Some(root) = std::env::var_os("MIEN_DATA_ROOT") {
        return Ok(PathBuf::from(root));
    }
    let home = std::env::var_os("HOME").ok_or(CoreError::Storage)?;
    Ok(PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("Mien"))
}

/// `status` 查询参数解析；未知取值是显式校验失败，不静默忽略。
///
/// # Errors
/// 取值不在 `active` / `archived` / `deleted` 内。
pub fn parse_status(value: &str) -> Result<ProfileStatus, CoreError> {
    match value {
        "active" => Ok(ProfileStatus::Active),
        "archived" => Ok(ProfileStatus::Archived),
        "deleted" => Ok(ProfileStatus::Deleted),
        other => Err(CoreError::validation(
            ErrorCode::ValidationFailed,
            format!("unknown profile status `{other}`"),
        )),
    }
}

// ---------------------------------------------------------------------------
// 代理检查（PRD-FR-022）。
//
// 复用共享引擎的管理 API：临时建入站/出站/规则三项资源，两段式探测（先节点 TCP
// 可达性以分类，再经引擎发一次 HTTP 请求），无论成败都在同一栈帧回收。节点失败
// 返回 `ok=false` + 稳定 `error_code`，不 panic、不改写成控制面错误。
// ---------------------------------------------------------------------------

/// 引擎管理 API 的共享句柄；只装 API 引用，不拥有进程。
struct CheckEngineHandle {
    api: Arc<GrpcXrayApi>,
}

/// 回显端点：未配置时检查失败关闭，而不是伪造一次节点失败。
fn echo_endpoint(configured: Option<&str>) -> Result<String, CoreError> {
    configured
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "no proxy check echo endpoint is configured",
            )
        })
}

/// 把脱敏视图 + 进程内凭据还原为引擎配置；传输/TLS 字段取自非秘密 `options`。
fn outbound_spec(
    data_root: &Path,
    view: &ProxyView,
    secret: &ProxySecret,
) -> Result<OutboundSpec, CoreError> {
    let option = |name: &str| {
        secret
            .options
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let config = ProxyConfig {
        protocol: protocol_for(view.kind)?,
        server: view.server.clone(),
        port: view.port,
        transport: match option("transport").as_deref() {
            Some("ws") => Transport::Ws,
            Some("grpc") => Transport::Grpc,
            Some("hysteria") => Transport::Hysteria,
            Some("quic") => Transport::Quic,
            _ => Transport::Tcp,
        },
        tls: TlsSettings {
            server_name: option("sni"),
            fingerprint: option("fingerprint"),
            allow_insecure: secret
                .options
                .get("allow_insecure")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reality_public_key: option("reality_pbk"),
            reality_short_id: option("reality_sid"),
        },
        mux: MuxSettings::default(),
        options: secret
            .options
            .iter()
            .filter_map(|(name, value)| value.as_str().map(|text| (name.clone(), text.to_owned())))
            .collect(),
        credentials: Credentials {
            values: secret.credentials.clone(),
        },
    };
    let key = MasterKey::load(data_root)?;
    build_outbound(&config, key.as_bytes())
}

/// 创建检查用临时入站、出站与规则；任一失败由调用方回收已建部分。
fn prepare_check(
    api: &dyn XrayApi,
    inbound_tag: &str,
    outbound_tag: &str,
    rule_tag: &str,
    port: u16,
    spec: &OutboundSpec,
) -> Result<(), CoreError> {
    api::ensure_inbound(
        api,
        api::Inbound {
            tag: inbound_tag.to_owned(),
            listen: "127.0.0.1".to_owned(),
            port,
            protocol: "http".to_owned(),
            settings: serde_json::json!({}),
        },
    )?;
    api::ensure_outbound(
        api,
        api::Outbound {
            tag: outbound_tag.to_owned(),
            protocol: spec.protocol.clone(),
            mux: spec.mux,
            transport: Transport::Tcp,
            settings: spec.settings.clone(),
            stream_settings: spec.stream_settings.clone(),
        },
    )?;
    api::ensure_rule(
        api,
        api::Rule {
            tag: rule_tag.to_owned(),
            inbound_tag: inbound_tag.to_owned(),
            outbound_tag: outbound_tag.to_owned(),
        },
    )
}

/// 按 tag 回收检查资源：先规则、再入站、最后出站；失败只记日志。
fn cleanup_check(api: &dyn XrayApi, inbound_tag: &str, outbound_tag: &str, rule_tag: &str) {
    for (kind, tag, result) in [
        ("rule", rule_tag, api::remove_rule(api, rule_tag)),
        (
            "inbound",
            inbound_tag,
            api::remove_inbound(api, inbound_tag),
        ),
        (
            "outbound",
            outbound_tag,
            api::remove_outbound(api, outbound_tag),
        ),
    ] {
        if let Err(error) = result {
            tracing::warn!(
                kind,
                tag,
                code = error.code().as_str(),
                "a proxy check resource could not be removed; it remains an engine orphan"
            );
        }
    }
}

/// 解析后的探测响应。
struct ParsedResponse {
    status: u16,
    echo: Option<EchoBody>,
}

/// 两段式探测：先预检节点可达性以分类，再经引擎的临时资源发起 HTTP 请求。
///
/// 探测跑在阻塞线程上：桌面宿主没有 `tokio` 依赖，而 `std::net` 的超时语义
/// 只在阻塞 API 上可靠；`spawn_blocking` 由 tauri 的运行时提供。
async fn probe_detached(
    target: ProbeTarget,
    port: u16,
    timeout: Duration,
) -> Result<ParsedResponse, CheckFailure> {
    tauri::async_runtime::spawn_blocking(move || probe_blocking(&target, port, timeout))
        .await
        .map_err(|_| CheckFailure::ConnectionFailed)?
}

/// `probe_detached` 的阻塞实现：经临时入站发一次 HTTP 请求并解析响应。
fn probe_blocking(
    target: &ProbeTarget,
    port: u16,
    timeout: Duration,
) -> Result<ParsedResponse, CheckFailure> {
    exchange(port, target, timeout)
}

/// 解析节点主机；只有代理节点主机名允许本地 bootstrap 解析（`REQ-PROXY-008`）。
fn resolve_node(host: &str, port: u16) -> Result<Vec<SocketAddr>, CheckFailure> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    // `ToSocketAddrs` 没有超时参数，超时由调用方的 TCP 预检预算兜底。
    match (host, port).to_socket_addrs() {
        Ok(addresses) => {
            let addresses: Vec<SocketAddr> = addresses.collect();
            if addresses.is_empty() {
                Err(CheckFailure::DnsFailed)
            } else {
                Ok(addresses)
            }
        }
        Err(_) => Err(CheckFailure::DnsFailed),
    }
}

/// 节点 TCP 可达性预检；区分拒绝连接与超时。
fn reach_node(addresses: &[SocketAddr], timeout: Duration) -> Result<(), CheckFailure> {
    let budget = timeout.min(MAX_REACH_TIMEOUT);
    let mut last = CheckFailure::ConnectionFailed;
    for address in addresses {
        match TcpStream::connect_timeout(address, budget) {
            Ok(stream) => {
                drop(stream);
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                last = CheckFailure::ConnectionRefused;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                last = CheckFailure::Timeout;
            }
            Err(_) => last = CheckFailure::ConnectionFailed,
        }
    }
    Err(last)
}

/// 经临时入站发出一次 HTTP 探测，并按截止时间读取有界响应。
fn exchange(
    port: u16,
    target: &ProbeTarget,
    timeout: Duration,
) -> Result<ParsedResponse, CheckFailure> {
    let mut stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), timeout)
        .map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                CheckFailure::Timeout
            } else {
                CheckFailure::ConnectionFailed
            }
        })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|_| CheckFailure::ConnectionFailed)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|_| CheckFailure::ConnectionFailed)?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: mien-proxy-check/1\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        target.absolute_uri(),
        target.authority
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|_| CheckFailure::ConnectionFailed)?;
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        if buffer.len() >= MAX_RESPONSE_BYTES {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(CheckFailure::Timeout);
            }
            Err(_) => break,
        }
    }
    parse_response(&buffer).ok_or(CheckFailure::ConnectionFailed)
}

/// 解析状态行、头与有界响应体；畸形响应按连接失败处理。
fn parse_response(bytes: &[u8]) -> Option<ParsedResponse> {
    let head_end = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    let mut parts = status_line.split_whitespace();
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let status: u16 = parts.next()?.parse().ok()?;
    let chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let body = &bytes[head_end + 4..];
    let body = if chunked {
        dechunk(body).unwrap_or_default()
    } else {
        body.to_vec()
    };
    Some(ParsedResponse {
        status,
        echo: parse_echo(&body),
    })
}

/// 最小 chunked 解码；畸形输入按空体处理。
fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = body.windows(2).position(|window| window == b"\r\n")?;
        let size_text = std::str::from_utf8(&body[..line_end]).ok()?;
        let size =
            usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).ok()?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if body.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

/// 回显响应里只取两个非秘密标量；缺字段或超长一律忽略。
fn parse_echo(body: &[u8]) -> Option<EchoBody> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let field = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .filter(|text| !text.is_empty() && text.chars().count() <= 128)
    };
    Some(EchoBody {
        exit_ip: field("ip"),
        region: field("region"),
    })
}

/// 与引擎入站同一约束：只绑定回环的临时端口。
fn free_loopback_port() -> Result<u16, CoreError> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| {
        CoreError::validation(
            ErrorCode::ProxyInboundConflict,
            "no loopback port available",
        )
    })?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|_| {
            CoreError::validation(
                ErrorCode::ProxyInboundConflict,
                "no loopback port available",
            )
        })
}

/// 链接片段里的百分号解码；非法序列保留原字节，只求名称可读。
fn percent_decode_lossy(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|value| value as u8)
}

// ---------------------------------------------------------------------------
// 档案列表筛选（PRD-FR-002）与内核能力清单视图（PRD-FR-012 / FR-015）。
//
// 分组、标签与运行状态都不在 `profiles` 行上（前两者是关系表，后者只在进程内
// 监督器里），因此名称/生命周期条件下推到仓储，其余条件在视图上过滤。扫描上限
// 防止无命中筛选把整库读进内存。
// ---------------------------------------------------------------------------

/// 列表筛选输入；字段全部可选，缺省即不筛选。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileFilter {
    pub limit: Option<u32>,
    pub cursor: Option<String>,
    /// 名称模糊匹配（仓储实现为 `name LIKE`）。
    pub search: Option<String>,
    /// 生命周期状态：`active` / `archived` / `deleted`。
    pub status: Option<String>,
    /// 分组 ID 或分组名。分组名在库内唯一。
    pub group: Option<String>,
    /// 标签名。
    pub tag: Option<String>,
    /// 运行状态：`starting` / `running` / `stopping` / `stopped` / `crashed` / `failed`。
    pub runtime_state: Option<String>,
}

/// 运行状态查询参数解析；未知取值是显式校验失败，不静默忽略。
///
/// # Errors
/// 取值不属于六个运行时状态之一。
pub fn parse_runtime_state(value: &str) -> Result<RuntimeState, CoreError> {
    match value {
        "starting" => Ok(RuntimeState::Starting),
        "running" => Ok(RuntimeState::Running),
        "stopping" => Ok(RuntimeState::Stopping),
        "stopped" => Ok(RuntimeState::Stopped),
        "crashed" => Ok(RuntimeState::Crashed),
        "failed" => Ok(RuntimeState::Failed),
        other => Err(CoreError::validation(
            ErrorCode::ValidationFailed,
            format!("unknown runtime state `{other}`"),
        )),
    }
}

/// 单个筛选请求最多翻页次数；超出后返回已命中项与未读部分的游标。
const FILTER_MAX_PAGES: usize = 4;

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// 视图上的有效运行状态；从未启动过的档案是 `stopped`。
fn effective_state(view: &ProfileView) -> RuntimeState {
    view.runtime
        .as_ref()
        .map_or(RuntimeState::Stopped, |runtime| runtime.state)
}

impl AppState {
    /// 带筛选的档案列表；条件见 [`ProfileFilter`]。
    ///
    /// 关系与运行状态条件在取到视图后过滤，`nextCursor` 指向第一个未读的行，
    /// 因此筛选结果不会漏掉后续页。
    ///
    /// # Errors
    /// 状态或运行状态取值未知，或存储不可读。
    pub async fn list_profiles_filtered(
        &self,
        filter: ProfileFilter,
    ) -> Result<ProfileListView, CoreError> {
        let limit = filter.limit.unwrap_or(50).clamp(1, 100) as usize;
        let status = filter.status.as_deref().map(parse_status).transpose()?;
        let runtime_state = trimmed(filter.runtime_state.as_deref())
            .map(parse_runtime_state)
            .transpose()?;
        let group = trimmed(filter.group.as_deref());
        let tag = trimmed(filter.tag.as_deref());
        let search = trimmed(filter.search.as_deref()).map(str::to_owned);

        let mut items: Vec<ProfileView> = Vec::new();
        let mut next_cursor = filter.cursor.clone();
        for _ in 0..FILTER_MAX_PAGES {
            let page = self
                .list_profiles(ProfileQuery {
                    cursor: next_cursor.clone(),
                    limit: Some(limit as u32),
                    search: search.clone(),
                    status,
                })
                .await?;
            next_cursor = page.next_cursor.clone();
            let empty = page.items.is_empty();
            for view in page.items {
                if runtime_state.is_some_and(|wanted| effective_state(&view) != wanted) {
                    continue;
                }
                if tag.is_some_and(|tag| !view.tags.iter().any(|name| name == tag)) {
                    continue;
                }
                if let Some(group) = group
                    && !self
                        .profile_in_group(&view.profile.id.0, group, view.group_id.as_deref())
                        .await?
                {
                    continue;
                }
                items.push(view);
                if items.len() == limit {
                    return Ok(ProfileListView { items, next_cursor });
                }
            }
            if empty || next_cursor.is_none() {
                break;
            }
        }
        Ok(ProfileListView { items, next_cursor })
    }

    /// 分组匹配：ID 直接比对；否则按分组名（库内唯一）比对。
    async fn profile_in_group(
        &self,
        profile_id: &str,
        group: &str,
        group_id: Option<&str>,
    ) -> Result<bool, CoreError> {
        if group_id == Some(group) {
            return Ok(true);
        }
        let relations =
            mien_core::storage::profile::relations(self.repository.pool(), profile_id).await?;
        Ok(relations
            .group
            .is_some_and(|relations| relations.name == group))
    }

    /// 内核能力清单视图：UI 只渲染这里声明的开关与取值（PRD-FR-012），
    /// 限制说明取自清单与 `docs/KNOWN-LIMITATIONS.md`（PRD-FR-015）。
    pub fn capabilities(&self) -> CapabilityView {
        let platforms = [Platform::Windows, Platform::Macos, Platform::Linux]
            .into_iter()
            .map(|platform| self.platform_capabilities(platform))
            .collect();
        CapabilityView {
            kernel_version: self.manifest.kernel_version.clone(),
            platform: self.manifest.platform.clone(),
            sandbox_kind: self.manifest.sandbox_kind.clone(),
            headless_chrome_ua_patch: self.manifest.headless_chrome_ua_patch,
            limitations: self.manifest.limitations.clone(),
            known_issues: self.manifest.known_issues.clone(),
            seed_derived: self.manifest.seed_derived.clone(),
            trait_classes: trait_classes_view(&self.manifest),
            flags: self
                .manifest
                .flags
                .iter()
                .map(|(name, spec)| FlagCapabilityView {
                    name: name.clone(),
                    value_type: spec.value_type.clone().unwrap_or_default(),
                    description: spec.description.clone().unwrap_or_default(),
                })
                .collect(),
            engine: mien_core::kernel::admission::engine_provenance(),
            network_controls: NetworkControlView {
                doh_mode: match self.manifest.network_controls.doh_mode {
                    NetworkDohMode::Disabled => "disabled".to_owned(),
                    NetworkDohMode::Unsupported => "unsupported".to_owned(),
                },
                ipv6_mode: match self.manifest.network_controls.ipv6_mode {
                    NetworkIpv6Mode::Block => "block".to_owned(),
                    NetworkIpv6Mode::Unsupported => "unsupported".to_owned(),
                },
            },
            platforms,
        }
    }

    fn platform_capabilities(&self, platform: Platform) -> PlatformCapabilitiesView {
        let declared = |name: &str| -> Vec<String> {
            let Some(flag) = self.manifest.flags.get(name) else {
                return Vec::new();
            };
            self.manifest
                .values_for(flag, platform)
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        };
        let window_sizes = self
            .manifest
            .flags
            .get("window-size")
            .map(|flag| self.manifest.values_for(flag, platform))
            .unwrap_or_default()
            .iter()
            .filter_map(|value| {
                let (width, height) = value.as_str()?.split_once(',')?;
                Some(WindowSizeView {
                    width: width.trim().parse().ok()?,
                    height: height.trim().parse().ok()?,
                })
            })
            .collect();
        let hardware_concurrency = self
            .manifest
            .flags
            .get("fingerprint-hardware-concurrency")
            .map(|flag| self.manifest.values_for(flag, platform))
            .unwrap_or_default()
            .iter()
            .filter_map(|value| value.as_u64().and_then(|count| u32::try_from(count).ok()))
            .collect();
        PlatformCapabilitiesView {
            platform: match platform {
                Platform::Windows => "windows",
                Platform::Macos => "macos",
                Platform::Linux => "linux",
            },
            brands: declared("fingerprint-brand"),
            hardware_concurrency,
            window_sizes,
            // 只暴露清单确认有目标效果的类别；font/clientrects 不在其中。
            spoof_categories: declared("disable-spoofing"),
        }
    }
}

/// 内核能力清单视图（`kernel_capabilities` 返回值）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityView {
    pub kernel_version: String,
    pub platform: String,
    pub sandbox_kind: String,
    pub headless_chrome_ua_patch: bool,
    pub limitations: Vec<String>,
    pub known_issues: Vec<String>,
    pub seed_derived: Vec<String>,
    /// `REQ-FP-016`：探针可观测特征的归因。UI 与测试报告都读这一份，
    /// 避免两处各写一遍、各自漂移。
    pub trait_classes: TraitClassesView,
    pub network_controls: NetworkControlView,
    pub platforms: Vec<PlatformCapabilitiesView>,
    /// 清单声明的启动 flag 及其类型/取值；`UI-012` 要求原样展示。
    pub flags: Vec<FlagCapabilityView>,
    /// 钉住引擎的许可与来源；清单不可解析时为 `None`，界面隐藏该区块。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<mien_core::kernel::admission::EngineProvenance>,
}

/// 从清单构建三类归因视图。
///
/// 只列能归类的键：派生取自 `seed_derived` 与判据点名的派生集，宿主绑定取自
/// 判据点名的固定集合。归不进任何一类的键不出现 —— 报告不该假装它归过类。
fn trait_classes_view(manifest: &mien_core::fingerprint::CapabilityManifest) -> TraitClassesView {
    use mien_core::fingerprint::classify;

    let mut explicit = Vec::new();
    let mut derived = Vec::new();
    let mut host_bound = Vec::new();
    for name in classify::OBSERVED_TRAITS {
        match classify::classify(name, &manifest.seed_derived) {
            Some(classify::TraitClass::Explicit) => explicit.push((*name).to_owned()),
            Some(classify::TraitClass::Derived) => derived.push((*name).to_owned()),
            Some(classify::TraitClass::HostBound) => host_bound.push((*name).to_owned()),
            None => {}
        }
    }
    TraitClassesView {
        seed_difference_keys: explicit.iter().chain(derived.iter()).cloned().collect(),
        explicit,
        derived,
        host_bound,
        must_be_host_bound: classify::HOST_BOUND_TRAITS
            .iter()
            .map(|entry| (*entry).to_owned())
            .collect(),
    }
}

/// `REQ-FP-016` 的三类归因视图：UI 与测试报告共用同一份事实。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraitClassesView {
    pub explicit: Vec<String>,
    pub derived: Vec<String>,
    pub host_bound: Vec<String>,
    /// 判据点名、必须始终落在 host-bound 的字段（`navigator.plugins` 等）。
    pub must_be_host_bound: Vec<String>,
    /// 跨种子差异率的分母只含这些键；宿主绑定字段不在其中。
    pub seed_difference_keys: Vec<String>,
}

/// 单个 flag 的清单声明。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagCapabilityView {
    pub name: String,
    pub value_type: String,
    pub description: String,
}

/// 网络控制项的清单声明；`unsupported` 表示内核不支持，UI 不得宣传。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkControlView {
    pub doh_mode: String,
    pub ipv6_mode: String,
}

/// 单个平台声明的取值集合；空列表表示清单不限制该维度。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilitiesView {
    pub platform: &'static str,
    pub brands: Vec<String>,
    pub hardware_concurrency: Vec<u32>,
    pub window_sizes: Vec<WindowSizeView>,
    pub spoof_categories: Vec<String>,
}

/// 清单声明的窗口尺寸（`window-size` 是 `WIDTH,HEIGHT` 字符串）。
#[derive(Debug, Clone, Serialize)]
pub struct WindowSizeView {
    pub width: u32,
    pub height: u32,
}
