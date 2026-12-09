//! T20 proxy end-to-end: real HTTP traffic through the Mien shared engine into a
//! controlled Xray server inbound and out to a loopback ECHO origin.
//!
//! `xray_integration.rs` only proves the engine *accepted* an outbound
//! configuration. This test proves traffic actually leaves through it:
//!
//! ```text
//! test HTTP client -> engine loopback HTTP inbound (Mien) -> shared outbound
//!   -> controlled Xray server inbound -> freedom -> ECHO origin
//! ```
//!
//! Discriminators against a direct connection, all measured, none inferred:
//!
//! 1. The origin is addressed by a name generated per run (`proxy-e2e-<run>.test`)
//!    that only the controlled server Xray can resolve, through `dns.hosts` in its
//!    own config. `getaddrinfo` here fails, so a direct fetch of the same URL is
//!    impossible, and the engine has no direct outbound either.
//! 2. The ECHO origin records the peer of every connection. A calibration request
//!    made directly by this process makes ECHO report *this process's* port; the
//!    proxied request reports a different peer port, so another process opened it.
//! 3. The controlled server's own counter (`inbound>>><tag>>>>traffic>>>uplink`)
//!    grows only for the successful request, and its log shows the
//!    `[<inbound> -> <outbound>]` hop.
//!
//! Negative controls live in their own tests because both of them make the engine
//! emit a warning line, and [`EngineProcess`] currently dies on the first one after
//! startup (see `docs/spikes/proxy-e2e/README.md`, "Known engine defect"). Each
//! control therefore gets a fresh engine and asserts only what is observed outside
//! it: the origin sees nothing and the server counter does not move.
//!
//! `MIEN_XRAY_BIN` unset prints an explicit skip and returns; it never passes
//! silently.

use std::{
    collections::BTreeMap,
    net::ToSocketAddrs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use mien_core::{
    domain::profile::{Profile, ProfileId, ProfileMode, ProfileStatus},
    error::ErrorCode,
    fingerprint::spec::{FingerprintSpec, Platform},
    proxy::{
        api::{self, XrayApi},
        attach::GatewayAttach,
        engine::{EngineBinary, EngineController, EngineExit, EngineProcess, EngineState},
        keys::{
            Credentials, MuxSettings, ProxyConfig, ProxyProtocol, TlsSettings, Transport,
            build_outbound,
        },
    },
    runtime::{
        ProxyAttach, RestartPolicy, RuntimeState, RuntimeSupervisor, StartProfile,
        probe::{process_alive, process_belongs_to, process_group_alive},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Skip reason required when the engine binary is not configured.
const SKIP_MESSAGE: &str = "skipped: MIEN_XRAY_BIN not set";

/// Fixture with the scenario table and the expectations this test enforces.
const FIXTURE: &str = "fixtures/proxy/e2e-scenarios.json";

/// A single proxied request must not hang the test.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Waiting for a started process to accept connections.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

fn binary() -> Option<PathBuf> {
    match std::env::var_os("MIEN_XRAY_BIN") {
        Some(value) => Some(PathBuf::from(value)),
        None => {
            eprintln!("{SKIP_MESSAGE}");
            None
        }
    }
}

fn digest(path: &Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

/// Ephemeral loopback port; released before the caller binds it for real.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// 服务端显式无沙箱门禁：脚本内核在清单里没有沙箱机制，只有显式开关加
/// 包含性探针才允许启动。
fn unsandboxed_server_gate() -> mien_core::runtime::SandboxGate {
    fn pass(_: &str) -> Result<(), mien_core::CoreError> {
        Ok(())
    }
    mien_core::runtime::SandboxGate::server(true, Some(Arc::new(pass)))
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    origin_host_template: String,
    echo_path_template: String,
    server_inbound_tag: String,
    server_outbound_tag: String,
    scenarios: Vec<Scenario>,
    expect: Expect,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scenario {
    name: String,
    protocol: ProxyProtocol,
    credentials: BTreeMap<String, String>,
    rejected_credentials: BTreeMap<String, String>,
    #[serde(default)]
    options: BTreeMap<String, String>,
    #[serde(default)]
    mux: Mux,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(default)]
struct Mux {
    enabled: bool,
    concurrency: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Expect {
    proxied: Proxied,
    rejected: Rejected,
    origin_host_resolvable_locally: bool,
    server_inbound_uplink_bytes: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Proxied {
    http_status: u16,
    body_contains: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rejected {
    echo_requests: usize,
}

fn fixture() -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(FIXTURE);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} unreadable: {error}", path.display()));
    let fixture: Fixture = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} invalid: {error}", path.display()));
    assert!(!fixture.scenarios.is_empty(), "{FIXTURE} has no scenarios");
    fixture
}

fn scenario<'a>(fixture: &'a Fixture, name: &str) -> &'a Scenario {
    fixture
        .scenarios
        .iter()
        .find(|candidate| candidate.name == name)
        .unwrap_or_else(|| panic!("scenario {name} missing from {FIXTURE}"))
}

/// Parses the fixture's `>N` uplink expectation into `N`.
fn uplink_threshold(expectation: &str) -> u64 {
    let digits = expectation.strip_prefix('>').unwrap_or_else(|| {
        panic!("serverInboundUplinkBytes must be a `>` comparison, found {expectation}")
    });
    digits
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("serverInboundUplinkBytes is not a number: {expectation}"))
}

// ---------------------------------------------------------------------------
// Controlled Xray server (the "node")
// ---------------------------------------------------------------------------

/// A real Xray process acting as the node: one authenticated inbound, one freedom
/// outbound, and a `dns.hosts` entry that only this process can resolve.
struct ServerProcess {
    child: Child,
    _dir: tempfile::TempDir,
    port: u16,
    api_port: u16,
    log: PathBuf,
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl ServerProcess {
    /// Protocol-specific inbound settings for the controlled node.
    fn inbound(protocol: ProxyProtocol, credentials: &BTreeMap<String, String>) -> Value {
        let credential = |name: &str| {
            credentials
                .get(name)
                .cloned()
                .unwrap_or_else(|| panic!("scenario credential {name} missing"))
        };
        match protocol {
            ProxyProtocol::Vless => json!({
                "protocol": "vless",
                "settings": {"clients": [{"id": credential("id")}], "decryption": "none"}
            }),
            ProxyProtocol::Vmess => json!({
                "protocol": "vmess",
                "settings": {"clients": [{"id": credential("id"), "alterId": 0}]}
            }),
            ProxyProtocol::Shadowsocks => json!({
                "protocol": "shadowsocks",
                "settings": {
                    "method": credential("method"),
                    "password": credential("password"),
                    "network": "tcp"
                }
            }),
            ProxyProtocol::Trojan => json!({
                "protocol": "trojan",
                "settings": {"clients": [{"password": credential("password")}]}
            }),
            // HTTP 入站的 `accounts` 是 `[]*conf.HTTPAccount`，不是 proto 里写的
            // map；`json: cannot unmarshal object into Go struct field` 就是这么来的。
            ProxyProtocol::Http => json!({
                "protocol": "http",
                "settings": {
                    "accounts": [{"user": credential("username"), "pass": credential("password")}]
                }
            }),
            other => panic!("scenario protocol {other:?} has no controlled server"),
        }
    }

    fn config(
        case: &Scenario,
        fixture: &Fixture,
        port: u16,
        api_port: u16,
        origin_host: &str,
    ) -> Value {
        let mut credentials = case.credentials.clone();
        if case.protocol == ProxyProtocol::Shadowsocks {
            credentials.insert(
                "method".into(),
                case.options
                    .get("method")
                    .cloned()
                    .unwrap_or_else(|| "aes-256-gcm".into()),
            );
        }
        let inbound = Self::inbound(case.protocol, &credentials);
        let inbound_tag = &fixture.server_inbound_tag;
        let outbound_tag = &fixture.server_outbound_tag;
        json!({
            "log": {"loglevel": "debug"},
            "api": {"tag": "api", "services": ["StatsService"]},
            "stats": {},
            "policy": {"system": {"statsInboundUplink": true, "statsInboundDownlink": true}},
            "inbounds": [
                {
                    "tag": "api",
                    "listen": "127.0.0.1",
                    "port": api_port,
                    "protocol": "dokodemo-door",
                    "settings": {"address": "127.0.0.1"}
                },
                {
                    "tag": inbound_tag,
                    "listen": "127.0.0.1",
                    "port": port,
                    "protocol": inbound["protocol"],
                    "settings": inbound["settings"]
                }
            ],
            // `finalRules: allow` is required: v26.11.9 freedom blocks loopback
            // targets by default, which would mask the tunnel with a policy error.
            "outbounds": [{
                "tag": outbound_tag,
                "protocol": "freedom",
                "settings": {
                    "domainStrategy": "UseIP",
                    "finalRules": [{"action": "allow"}]
                }
            }],
            // Only this process may resolve the origin name.
            "dns": {"hosts": {origin_host: "127.0.0.1"}, "queryStrategy": "UseIPv4"},
            "routing": {
                "domainStrategy": "AsIs",
                "rules": [
                    {"type": "field", "inboundTag": ["api"], "outboundTag": "api"},
                    {"type": "field", "inboundTag": [inbound_tag], "outboundTag": outbound_tag}
                ]
            }
        })
    }

    async fn start(bin: &Path, fixture: &Fixture, case: &Scenario, origin_host: &str) -> Self {
        let port = free_port();
        let api_port = free_port();
        let dir = tempfile::tempdir().unwrap();
        let config = Self::config(case, fixture, port, api_port, origin_host);
        let config_path = dir.path().join("server.json");
        std::fs::write(&config_path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
        let log = dir.path().join("server.log");
        let stdout = std::fs::File::create(&log).unwrap();
        let stderr = stdout.try_clone().unwrap();
        let child = Command::new(bin)
            .arg("run")
            .arg(format!("-config={}", config_path.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn()
            .unwrap();
        let server = Self {
            child,
            _dir: dir,
            port,
            api_port,
            log,
        };
        // 启动失败时把受控节点自己的 stderr 打出来：只报「端口没监听」
        // 会把配置错误藏起来，这正是 `PROXY-001` 首次变红时的情形。
        let deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
        while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "controlled server did not listen on 127.0.0.1:{port} within {STARTUP_TIMEOUT:?}; log:\n{}",
                server.log_text()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        server
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `inbound>>><tag>>>>traffic>>>uplink` as measured inside the server process.
async fn server_inbound_uplink(bin: &Path, api_port: u16, tag: &str) -> u64 {
    server_inbound_counter(bin, api_port, tag, "uplink").await
}

async fn server_inbound_counter(bin: &Path, api_port: u16, tag: &str, direction: &str) -> u64 {
    let pattern = format!("inbound>>>{tag}>>>traffic>>>{direction}");
    let output = tokio::process::Command::new(bin)
        .args([
            "api",
            "statsquery",
            &format!("--server=127.0.0.1:{api_port}"),
            "-pattern",
            &pattern,
        ])
        .output()
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| json!({}));
    value["stat"]
        .as_array()
        .and_then(|stats| {
            stats
                .iter()
                .find(|stat| stat["name"] == pattern)
                .and_then(|stat| stat["value"].as_u64())
        })
        .unwrap_or(0)
}

/// True when the controlled server logged a completed `[inbound -> outbound]` hop.
fn server_log_has_hop(server: &ServerProcess, fixture: &Fixture) -> bool {
    let hop = format!(
        "[{} -> {}]",
        fixture.server_inbound_tag, fixture.server_outbound_tag
    );
    server.log_text().contains(&hop)
}

// ---------------------------------------------------------------------------
// ECHO origin
// ---------------------------------------------------------------------------

/// One connection observed by the ECHO origin.
#[derive(Clone, Debug)]
struct EchoHit {
    peer: String,
    request_line: String,
}

/// Loopback HTTP origin that echoes the peer address it actually saw.
struct Echo {
    port: u16,
    hits: Arc<Mutex<Vec<EchoHit>>>,
}

impl Echo {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let recorded = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, peer)) = listener.accept().await else {
                    return;
                };
                let recorded = recorded.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                        }
                    }
                    let request_line = String::from_utf8_lossy(&buffer)
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    recorded.lock().unwrap().push(EchoHit {
                        peer: peer.to_string(),
                        request_line: request_line.clone(),
                    });
                    let body = format!("peer={peer} req={request_line}\n");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self { port, hits }
    }

    fn hits(&self) -> Vec<EchoHit> {
        self.hits.lock().unwrap().clone()
    }

    fn hit_count(&self) -> usize {
        self.hits.lock().unwrap().len()
    }
}

// ---------------------------------------------------------------------------
// HTTP client
// ---------------------------------------------------------------------------

struct Response {
    status: u16,
    body: String,
    /// Loopback port this process used for the hop it made itself.
    local_port: u16,
    /// Wall time from connect to last byte; drives the `PERF-005` baseline log.
    elapsed: std::time::Duration,
}

impl Response {
    fn ok(&self) -> bool {
        self.status == 200
    }
}

/// One HTTP/1.1 request to a loopback port. Callers always pass an absolute-form
/// URI, which the engine's HTTP inbound requires.
async fn http_request(port: u16, uri: &str, host: &str) -> Result<Response, String> {
    let started = std::time::Instant::now();
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|error| format!("connect 127.0.0.1:{port}: {error}"))?;
    let local_port = stream.local_addr().map_err(|e| e.to_string())?.port();
    let request = format!(
        "GET {uri} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: mien-proxy-e2e\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("write: {error}"))?;
    let mut raw = Vec::new();
    match tokio::time::timeout(REQUEST_TIMEOUT, stream.read_to_end(&mut raw)).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(format!("read: {error}")),
        Err(_) => return Err(format!("read timed out after {REQUEST_TIMEOUT:?}")),
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("no HTTP response head: {text}"))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| format!("no HTTP status line: {head}"))?;
    Ok(Response {
        status,
        body: body.to_owned(),
        local_port,
        elapsed: started.elapsed(),
    })
}

// ---------------------------------------------------------------------------
// Assertions shared by every scenario
// ---------------------------------------------------------------------------

/// Origin host and path that only the controlled server can serve.
struct Target {
    host: String,
    path: String,
}

impl Target {
    fn from_fixture(fixture: &Fixture, scenario_name: &str) -> Self {
        Self {
            host: fixture
                .origin_host_template
                .replace("{run}", &format!("{}-{}", std::process::id(), free_port())),
            path: fixture
                .echo_path_template
                .replace("{scenario}", scenario_name),
        }
    }

    fn authority(&self, port: u16) -> String {
        format!("{}:{port}", self.host)
    }

    fn uri(&self, port: u16) -> String {
        format!("http://{}{}", self.authority(port), self.path)
    }
}

/// Proves the origin name cannot be resolved here, so nothing can reach it directly.
fn assert_origin_name_unresolvable(fixture: &Fixture, target: &Target, port: u16) {
    let resolvable = target.authority(port).to_socket_addrs().is_ok();
    assert_eq!(
        resolvable, fixture.expect.origin_host_resolvable_locally,
        "{} resolution must be {} for the proxy proof to hold: a resolvable origin \
         name would let a direct connection explain the observed traffic",
        target.host, fixture.expect.origin_host_resolvable_locally
    );
}

/// Direct calibration: this process reaches the origin itself, so the origin
/// reports this process's own port. Establishes what "not proxied" looks like.
async fn calibrate(echo: &Echo, target: &Target) -> Response {
    let response = http_request(echo.port, &target.path, &target.authority(echo.port))
        .await
        .expect("direct calibration request to the ECHO origin failed");
    assert!(
        response.ok(),
        "ECHO direct calibration returned {}",
        response.status
    );
    assert!(
        response
            .body
            .contains(&format!("peer=127.0.0.1:{}", response.local_port)),
        "ECHO calibration did not report this process's port {}: {}",
        response.local_port,
        response.body
    );
    response
}

fn proxy_config(
    case: &Scenario,
    credentials: &BTreeMap<String, String>,
    server_port: u16,
) -> ProxyConfig {
    ProxyConfig {
        protocol: case.protocol,
        server: "127.0.0.1".into(),
        port: server_port,
        transport: Transport::Tcp,
        tls: TlsSettings::default(),
        mux: MuxSettings {
            enabled: case.mux.enabled,
            concurrency: case.mux.concurrency,
        },
        options: case.options.clone(),
        credentials: Credentials {
            values: credentials.clone(),
        },
    }
}

/// Starts the Mien shared engine and one runtime binding for `case`.
async fn start_engine_with_binding(
    bin: &Path,
    case: &Scenario,
    credentials: &BTreeMap<String, String>,
    server_port: u16,
    runtime: &str,
) -> (
    EngineProcess,
    Arc<EngineController<mien_core::proxy::api::GrpcXrayApi>>,
    GatewayAttach<mien_core::proxy::api::GrpcXrayApi>,
    mien_core::proxy::keys::OutboundSpec,
) {
    let engine = EngineProcess::start(bin, &digest(bin)).await.unwrap();
    let controller = Arc::new(EngineController::with_fallback(engine.api(), false));
    controller.set_state(EngineState::Running);
    let spec = build_outbound(
        &proxy_config(case, credentials, server_port),
        b"t20-proxy-e2e-master",
    )
    .unwrap();
    let attach = GatewayAttach::new(controller.clone(), spec.clone());
    attach
        .attach(runtime)
        .unwrap_or_else(|error| panic!("{runtime}: engine attach failed: {error}"));
    (engine, controller, attach, spec)
}

// ---------------------------------------------------------------------------
// Positive path
// ---------------------------------------------------------------------------

async fn proxied_traffic_traverses_shared_engine(name: &str) {
    let Some(bin) = binary() else { return };
    let fixture = fixture();
    let case = scenario(&fixture, name);
    let target = Target::from_fixture(&fixture, name);

    // Negative-resolvability first: without it, nothing below is evidence.
    assert_origin_name_unresolvable(&fixture, &target, free_port());

    let echo = Echo::start().await;
    let mut server = ServerProcess::start(&bin, &fixture, case, &target.host).await;
    let direct = calibrate(&echo, &target).await;

    let runtime = format!("t20-{name}");
    let (mut engine, controller, attach, spec) =
        start_engine_with_binding(&bin, case, &case.credentials, server.port, &runtime).await;
    let binding = controller.binding(&runtime).unwrap();
    assert_eq!(
        attach.outbound_key().expect("outbound key"),
        &spec.key,
        "{name}: attach does not use the shared outbound key"
    );
    assert_eq!(
        controller.ref_count(&spec.key),
        1,
        "{name}: shared outbound refcount is not 1"
    );
    assert!(
        engine
            .api()
            .list_outbounds()
            .unwrap()
            .iter()
            .any(|outbound| outbound.tag == spec.tag),
        "{name}: shared outbound missing from the engine"
    );

    let hits_before = echo.hit_count();
    let uplink_before =
        server_inbound_uplink(&bin, server.api_port, &fixture.server_inbound_tag).await;
    let uri = target.uri(echo.port);
    let proxied = http_request(binding.proxy_port, &uri, &target.authority(echo.port))
        .await
        .unwrap_or_else(|error| panic!("{name}: request through the engine failed: {error}"));

    // Evidence 1: a real HTTP response produced by the origin.
    assert_eq!(
        proxied.status, fixture.expect.proxied.http_status,
        "{name}: unexpected status through the engine, body {:?}",
        proxied.body
    );
    for needle in &fixture.expect.proxied.body_contains {
        let needle = needle.replace("{path}", &target.path);
        assert!(
            proxied.body.contains(&needle),
            "{name}: ECHO body {:?} does not contain {needle:?}",
            proxied.body
        );
    }

    // Evidence 2: the origin saw a peer that is neither of this process's sockets.
    let peer_port = proxied
        .body
        .split("peer=127.0.0.1:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|port| port.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("{name}: ECHO body has no peer: {:?}", proxied.body));
    assert_ne!(
        peer_port, direct.local_port,
        "{name}: origin saw this process's socket, not a proxied hop"
    );
    assert_ne!(
        peer_port, proxied.local_port,
        "{name}: origin saw the client-side hop port, not a proxied hop"
    );
    let hits = echo.hits();
    assert_eq!(
        hits.len(),
        hits_before + 1,
        "{name}: expected exactly one proxied origin connection, saw {hits:?}"
    );
    let hit = hits.last().unwrap();
    assert_eq!(hit.peer, format!("127.0.0.1:{peer_port}"));
    assert!(
        hit.request_line.contains(&target.path),
        "{name}: origin saw the wrong request line {:?}",
        hit.request_line
    );

    // Evidence 3: the controlled server's own counter and route log.
    let uplink = server_inbound_uplink(&bin, server.api_port, &fixture.server_inbound_tag).await;
    let threshold = uplink_threshold(&fixture.expect.server_inbound_uplink_bytes);
    assert!(
        uplink.saturating_sub(uplink_before) > threshold,
        "{name}: server inbound uplink grew by {} bytes, expected > {threshold} \
         ({uplink_before} -> {uplink})",
        uplink.saturating_sub(uplink_before)
    );
    let route_line = format!(
        "[{} -> {}]",
        fixture.server_inbound_tag, fixture.server_outbound_tag
    );
    // The server logs one line per accepted connection naming the destination it
    // dialled and the outbound it used. That line exists only for a completed
    // inbound handshake, so it also rules out a pre-auth rejection.
    // 受控节点的日志形态随入站协议而变：
    // - Tier A 的传输入站：`accepted tcp:host:port`
    // - HTTP 代理入站：引擎先发普通 `GET`（被拒/回退），再发 `CONNECT`，节点对
    //   隧道记的是 `accepted //host:port`——注意是 `//` 且没有 scheme。
    // 三种都带同一条 `[inbound -> outbound]` 路由尾缀，所以按协议选前缀即可。
    let accepted = match case.protocol {
        ProxyProtocol::Http => format!(
            "accepted //{}:{} [{} -> {}]",
            target.host, echo.port, fixture.server_inbound_tag, fixture.server_outbound_tag
        ),
        _ => format!(
            "accepted tcp:{}:{} [{} -> {}]",
            target.host, echo.port, fixture.server_inbound_tag, fixture.server_outbound_tag
        ),
    };
    let log = wait_for_log(
        &server,
        &[&accepted, route_line.as_str()],
        &engine.recent_logs(),
    )
    .await;
    assert!(
        log.contains(&accepted),
        "{name}: server log lacks the accepted-connection line {accepted:?}"
    );
    println!(
        "[t20 proxy-e2e] req=REQ-PROXY-001,REQ-PROXY-003,REQ-PROXY-005,REQ-PROXY-021 \
         scenario={name} protocol={} origin={} client_hop_port={} direct_peer_port={} \
         proxied_peer_port={peer_port} server_uplink_bytes={uplink_before}->{uplink} \
         server_route={route_line}",
        case.protocol.as_str(),
        target.authority(echo.port),
        proxied.local_port,
        direct.local_port,
    );

    // `PERF-005`：记录共享引擎转发的端到端耗时，并用直连做基线对照。
    // 共享 runner 上绝对值不可比，所以只记录、不断言；有意义的信号是反代与
    // 直连处于同一量级，而不是几十倍放大。
    println!(
        "[t20 proxy-e2e] perf=PERF-005 scenario={name} protocol={} \
         proxied_micros={} direct_micros={} overhead_ratio={:.2}",
        case.protocol.as_str(),
        proxied.elapsed.as_micros(),
        direct.elapsed.as_micros(),
        proxied.elapsed.as_secs_f64() / direct.elapsed.as_secs_f64().max(1e-9),
    );

    // Teardown while the engine is still healthy: no residue may survive.
    attach.detach(&runtime).unwrap();
    assert!(
        controller.bindings().is_empty(),
        "{name}: binding survived detach"
    );
    assert_eq!(
        controller.ref_count(&spec.key),
        0,
        "{name}: refcount did not return to zero"
    );
    assert!(
        !engine
            .api()
            .list_outbounds()
            .unwrap()
            .iter()
            .any(|outbound| outbound.tag == spec.tag),
        "{name}: shared outbound survived detach"
    );
    // Xray 关闭入站监听是异步的：`RemoveInbound` 返回不代表端口已释放。
    let closed_by = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if TcpStream::connect(("127.0.0.1", binding.proxy_port))
            .await
            .is_err()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < closed_by,
            "{name}: runtime inbound port still open after detach"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    engine.stop(Duration::from_secs(2)).await.unwrap();
    server.kill();
}

/// Polls the server log for every needle; a missing needle fails the test.
async fn wait_for_log(server: &ServerProcess, needles: &[&str], engine_logs: &[String]) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let text = server.log_text();
        if needles.iter().all(|needle| text.contains(needle)) {
            return text;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "controlled server log never showed {needles:?}; server tail:\n{}\nengine tail:\n{}",
            text.lines().rev().take(20).collect::<Vec<_>>().join("\n"),
            engine_logs
                .iter()
                .rev()
                .take(40)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// PRD-FR-016
// PRD-ACC-004
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vless_traffic_traverses_shared_engine() {
    proxied_traffic_traverses_shared_engine("vless-tcp").await;
}

// PRD-ACC-004
// PRD-FR-016
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vmess_traffic_traverses_shared_engine() {
    proxied_traffic_traverses_shared_engine("vmess-tcp").await;
}

// PRD-FR-016
// PRD-ACC-004
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadowsocks_traffic_traverses_shared_engine() {
    proxied_traffic_traverses_shared_engine("shadowsocks-tcp").await;
}

// PRD-ACC-004
// PRD-FR-016
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trojan_traffic_traverses_shared_engine() {
    proxied_traffic_traverses_shared_engine("trojan-tcp").await;
}

// PRD-FR-018
/// `PROXY-001` 的 HTTP 正路径：正确凭据穿过共享引擎到达源站。
///
/// 这条曾经记作已知缺陷（受控节点以 `failed to read http request > EOF` 结束）。
/// 修复是 `fac2f75`（PR #29）：出站除 `ServerEndpoint.user` 的 Account 外，
/// 还要在 `ClientConfig.header` 里发 `Proxy-Authorization`，请求才带得上凭据。
///
/// 现在它在 CI 里真跑：`proxy e2e` job 提供钉住的 Xray 二进制，日志显示
/// `server_uplink_bytes=0->941` 与 `server_route=[e2e-srv-in -> direct]`。
/// 错误凭据一侧由 `wrong_credentials_never_reach_origin` 覆盖。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_auth_traffic_traverses_shared_engine() {
    proxied_traffic_traverses_shared_engine("http-auth-tcp").await;
}

// ---------------------------------------------------------------------------
// Negative controls: each gets its own engine lifetime
// ---------------------------------------------------------------------------

/// Wrong credentials must never produce origin traffic, for any protocol.
///
/// Each iteration spawns its own engine because the resulting engine-side warning
/// is what kills the shared engine today; see the module docs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_credentials_never_reach_origin() {
    let Some(bin) = binary() else { return };
    let fixture = fixture();
    for case in &fixture.scenarios {
        let target = Target::from_fixture(&fixture, &case.name);
        let echo = Echo::start().await;
        let mut server = ServerProcess::start(&bin, &fixture, case, &target.host).await;
        let runtime = format!("t20-{}-rejected", case.name);
        let (mut engine, controller, attach, spec) = start_engine_with_binding(
            &bin,
            case,
            &case.rejected_credentials,
            server.port,
            &runtime,
        )
        .await;
        assert!(
            !engine
                .api()
                .list_outbounds()
                .unwrap()
                .iter()
                .filter(|outbound| outbound.tag == spec.tag)
                .collect::<Vec<_>>()
                .is_empty(),
            "{}: rejected outbound was not created",
            case.name
        );

        let hits_before = echo.hit_count();
        let uri = target.uri(echo.port);
        let binding = controller.binding(&runtime).unwrap();
        let outcome = http_request(binding.proxy_port, &uri, &target.authority(echo.port)).await;
        assert!(
            outcome.as_ref().map_or(true, |response| !response.ok()),
            "{}: wrong credentials produced a successful proxied response",
            case.name
        );
        assert_eq!(
            echo.hit_count() - hits_before,
            fixture.expect.rejected.echo_requests,
            "{}: wrong credentials reached the origin",
            case.name
        );
        // Authentication failed before any destination was dialled, so the server
        // log must never show the inbound-to-outbound hop. Its uplink counter does
        // grow from the rejected handshake, which is why it is not used here.
        assert!(
            !server_log_has_hop(&server, &fixture),
            "{}: server log shows an inbound-to-outbound hop for rejected credentials",
            case.name
        );
        println!(
            "[t20 proxy-e2e] req=REQ-PROXY-009,REQ-PROXY-014 scenario={}-rejected \
             protocol={} origin_hits={} server_route_hop=absent",
            case.name,
            case.protocol.as_str(),
            fixture.expect.rejected.echo_requests,
        );
        let _ = attach;
        // The shared engine may already be dead here (known defect); stop only if alive.
        if engine.api().probe().await.is_ok() {
            engine.stop(Duration::from_secs(1)).await.unwrap();
        }
        server.kill();
    }
}

// PRD-FR-021
/// With the node gone, the same request must fail and the origin must stay silent,
/// so the earlier success depended on the authenticated tunnel and the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dead_node_never_reaches_origin() {
    let Some(bin) = binary() else { return };
    let fixture = fixture();
    let case = scenario(&fixture, "vless-tcp");
    let target = Target::from_fixture(&fixture, &case.name);
    let echo = Echo::start().await;
    let mut server = ServerProcess::start(&bin, &fixture, case, &target.host).await;
    let runtime = "t20-dead-node";
    let (mut engine, controller, attach, _spec) =
        start_engine_with_binding(&bin, case, &case.credentials, server.port, runtime).await;
    let binding = controller.binding(runtime).unwrap();
    let uri = target.uri(echo.port);

    // Warm-up: the tunnel works while the node is alive.
    let warm = http_request(binding.proxy_port, &uri, &target.authority(echo.port))
        .await
        .expect("warm-up request through the engine failed");
    assert!(warm.ok(), "warm-up status {}", warm.status);

    let hits_before = echo.hit_count();
    server.kill();
    let outcome = http_request(binding.proxy_port, &uri, &target.authority(echo.port)).await;
    assert!(
        outcome.as_ref().map_or(true, |response| !response.ok()),
        "request succeeded without the controlled node"
    );
    assert_eq!(
        echo.hit_count(),
        hits_before,
        "origin saw traffic without the controlled node"
    );
    println!(
        "[t20 proxy-e2e] req=REQ-PROXY-009 scenario=dead-node protocol=vless \
         origin_hits_after_node_kill={hits_before}"
    );
    let _ = attach;
    if engine.api().probe().await.is_ok() {
        // 节点已被杀掉，引擎可能已经不健康；清理失败不改变本用例的结论。
        let _ = engine.stop(Duration::from_secs(1)).await;
    }
}

// PRD-ACC-008
/// PRD-FR-063：协议引擎的管理 API 只绑定回环，局域网地址不可达。
///
/// 配置里写 `127.0.0.1` 只是声明；这里真的把引擎拉起来，再用本机的非回环
/// 地址去连同一个端口，必须连不上。没有非回环地址的机器跳过。
#[tokio::test]
async fn engine_api_is_not_reachable_from_a_lan_address() {
    let Some(bin) = std::env::var_os("MIEN_XRAY_BIN").map(std::path::PathBuf::from) else {
        eprintln!("skipped: MIEN_XRAY_BIN not set");
        return;
    };
    if !bin.is_file() {
        eprintln!("skipped: MIEN_XRAY_BIN does not point at a file");
        return;
    }

    // 找一个本机的非回环 IPv4；没有就跳过，不能把"没有局域网"当成"不可达"。
    let Some(lan) = local_lan_ip() else {
        eprintln!("skipped: this host has no non-loopback IPv4 address");
        return;
    };

    // 引擎启动要求真实摘要，空串会被校验拒绝。
    let digest = mien_core::kernel::registry::binary_sha256(&bin).expect("hash the engine");
    let engine = mien_core::proxy::engine::EngineProcess::start(&bin, &digest)
        .await
        .expect("start the engine");
    let port = engine.api_port();
    assert!(port != 0, "the engine must report the port it bound");

    // 回环必须通。
    let loopback = std::net::TcpStream::connect_timeout(
        &([127, 0, 0, 1], port).into(),
        std::time::Duration::from_secs(5),
    );
    assert!(
        loopback.is_ok(),
        "the API must answer on loopback: {loopback:?}"
    );

    // 非回环必须连不上。
    let blocked = std::net::TcpStream::connect_timeout(
        &(lan, port).into(),
        std::time::Duration::from_secs(2),
    );
    assert!(
        blocked.is_err(),
        "the engine API answered on {lan}:{port}; it must bind loopback only"
    );
    drop(engine);
}

// VER-PROXY-017
/// 运行档案入站只绑定回环：非回环地址连不上；运行时结算后端口关闭。
///
/// 管理 API 的回环绑定由 `engine_api_is_not_reachable_from_a_lan_address` 钉住；
/// 这里钉住同一引擎创建的运行档案入站，避免只测控制面端口而放过数据面。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_runtime_inbound_is_loopback_only_and_closes_after_release() {
    let Some(bin) = binary() else { return };
    let Some(lan) = local_lan_ip() else {
        eprintln!("skipped: this host has no non-loopback IPv4 address");
        return;
    };
    let engine = EngineProcess::start(&bin, &digest(&bin))
        .await
        .expect("start the engine");
    let controller = Arc::new(EngineController::new(engine.api()));
    controller.set_state(EngineState::Running);
    let spec = build_outbound(
        &ProxyConfig {
            protocol: ProxyProtocol::Vless,
            server: "127.0.0.1".into(),
            port: 1,
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: BTreeMap::new(),
            credentials: Credentials {
                values: [("id".into(), "00000000-0000-4000-8000-000000000017".into())]
                    .into_iter()
                    .collect(),
            },
        },
        b"loopback-inbound",
    )
    .expect("spec");
    let attach = GatewayAttach::new(controller, spec);
    let runtime = "t20-loopback-inbound";
    let attachment = attach.attach(runtime).expect("attach");
    let port = attachment.port;

    assert!(
        TcpStream::connect(("127.0.0.1", port)).await.is_ok(),
        "the runtime inbound must serve loopback"
    );
    let blocked = std::net::TcpStream::connect_timeout(
        &(lan, port).into(),
        std::time::Duration::from_secs(2),
    );
    assert!(
        blocked.is_err(),
        "the runtime inbound answered on {lan}:{port}; it must bind loopback only"
    );

    attach.detach(runtime).expect("detach");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", port)).await.is_ok()
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        TcpStream::connect(("127.0.0.1", port)).await.is_err(),
        "the inbound port must close once the runtime settles"
    );
    let api = engine.api();
    assert!(
        api.list_inbounds()
            .expect("inbounds")
            .iter()
            .all(|inbound| inbound.tag != format!("rt:{runtime}:in")),
        "the runtime inbound survived its teardown"
    );
    assert!(
        api.list_rules()
            .expect("rules")
            .iter()
            .all(|rule| rule.tag != format!("rt:{runtime}:rule")),
        "the runtime rule survived its teardown"
    );
    drop(engine);
}

// VER-PROXY-023
/// 控制面崩溃注入：引擎继续运行，遗留的 `chk:*` 入站/规则/出站由接管清除，
/// 有效 `rt:*` 资源保留。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn takeover_clears_check_resources_and_keeps_runtime_resources() {
    let Some(bin) = binary() else { return };
    let engine = EngineProcess::start(&bin, &digest(&bin))
        .await
        .expect("start the engine");
    let api = engine.api();

    // 上一个控制面留下的运行档案资源。
    let runtime = "t20-takeover";
    let runtime_port = free_port();
    api::ensure_inbound(
        &*api,
        api::Inbound {
            tag: format!("rt:{runtime}:in"),
            listen: "127.0.0.1".into(),
            port: runtime_port,
            protocol: "http".into(),
            settings: json!({}),
        },
    )
    .expect("runtime inbound");
    api::ensure_rule(
        &*api,
        api::Rule {
            tag: format!("rt:{runtime}:rule"),
            inbound_tag: format!("rt:{runtime}:in"),
            outbound_tag: "block".into(),
        },
    )
    .expect("runtime rule");

    // 检查中途崩溃留下的三项 `chk:*` 资源。
    let check = "crashed-check";
    api::ensure_inbound(
        &*api,
        api::Inbound {
            tag: format!("chk:{check}:in"),
            listen: "127.0.0.1".into(),
            port: free_port(),
            protocol: "http".into(),
            settings: json!({}),
        },
    )
    .expect("check inbound");
    let check_spec = build_outbound(
        &ProxyConfig {
            protocol: ProxyProtocol::Vless,
            server: "127.0.0.1".into(),
            port: 1,
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: BTreeMap::new(),
            credentials: Credentials {
                values: [("id".into(), "00000000-0000-4000-8000-000000000023".into())]
                    .into_iter()
                    .collect(),
            },
        },
        b"takeover-check",
    )
    .expect("check spec");
    api::ensure_outbound(
        &*api,
        api::Outbound {
            tag: format!("chk:{check}:out"),
            protocol: check_spec.protocol.clone(),
            mux: check_spec.mux,
            transport: Transport::Tcp,
            settings: check_spec.settings.clone(),
            stream_settings: check_spec.stream_settings.clone(),
        },
    )
    .expect("check outbound");
    api::ensure_rule(
        &*api,
        api::Rule {
            tag: format!("chk:{check}:rule"),
            inbound_tag: format!("chk:{check}:in"),
            outbound_tag: format!("chk:{check}:out"),
        },
    )
    .expect("check rule");

    // 控制面崩溃：进程内绑定消失，引擎与它的资源仍在。
    let previous = Arc::new(EngineController::new(api.clone()));
    previous.set_state(EngineState::Running);
    drop(previous);

    // 接管的新控制面没有检查 lease，也没有旧绑定。
    let next = EngineController::new(api.clone());
    next.set_state(EngineState::Running);
    let report = next.take_over().expect("takeover");
    assert_eq!(report.checks_removed, 3, "three leftover check resources");
    assert_eq!(
        report.bindings_repaired, 0,
        "no in-process binding survives"
    );

    let inbounds = api.list_inbounds().expect("inbounds");
    assert!(
        inbounds
            .iter()
            .all(|inbound| !inbound.tag.starts_with("chk:")),
        "a leftover check inbound survived: {inbounds:?}"
    );
    assert!(
        inbounds
            .iter()
            .any(|inbound| inbound.tag == format!("rt:{runtime}:in")),
        "a valid runtime inbound must survive"
    );
    let rules = api.list_rules().expect("rules");
    assert!(
        rules.iter().all(|rule| !rule.tag.starts_with("chk:")),
        "a leftover check rule survived: {rules:?}"
    );
    assert!(
        rules
            .iter()
            .any(|rule| rule.tag == format!("rt:{runtime}:rule")),
        "a valid runtime rule must survive"
    );
    let outbounds = api.list_outbounds().expect("outbounds");
    assert!(
        outbounds
            .iter()
            .all(|outbound| !outbound.tag.starts_with("chk:")),
        "a leftover check outbound survived: {outbounds:?}"
    );
    drop(engine);
}

/// 返回本机的一个非回环 IPv4 地址。
fn local_lan_ip() -> Option<std::net::Ipv4Addr> {
    let output = std::process::Command::new("ifconfig").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("inet ") else {
            continue;
        };
        let addr = rest.split_whitespace().next()?;
        if let Ok(ip) = addr.parse::<std::net::Ipv4Addr>() {
            if !ip.is_loopback() && !ip.is_link_local() {
                return Some(ip);
            }
        }
    }
    None
}

/// 测试用服务端门禁：显式 `ALLOW_UNSANDBOXED=1` 且包含性探针通过。
fn proxied_profile() -> Profile {
    Profile {
        id: ProfileId::new(),
        name: "rebuild".into(),
        status: ProfileStatus::Active,
        fingerprint: FingerprintSpec::fresh(Platform::Macos).expect("spec"),
        start_url: None,
        notes: None,
        kernel_version: "148".into(),
        mode: ProfileMode::Headful,
        automation_api: false,
        proxy_id: Some("proxy-1".into()),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        archived_at: None,
        deleted_at: None,
        deletion_error: None,
    }
}

/// VER-PROXY-022: killing the shared engine makes the proxied runtime's only
/// egress fail closed, keeps the live kernel running on its original
/// `proxy_port`, and a bounded rebuild on the same management API port restores
/// the outbound, inbound and rule so the kernel keeps running.
///
/// Gated on `MIEN_XRAY_BIN` like the rest of this file; the kernel is a stub
/// process because this clause is about the engine reaction, not Chromium.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_xray_rebuild_restores_a_live_kernel_on_its_original_port() {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(bin) = binary() else { return };
    let bin_sha = digest(&bin);
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");

    // A live, attributable stub kernel; the engine under test is real.
    let kernel = dir.path().join("kernel");
    std::fs::write(&kernel, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
    std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let kernel_sha = digest(&kernel);

    let engine = EngineProcess::start(&bin, &bin_sha).await.expect("engine");
    let api_port = engine.api_port();
    let engine_pid = engine.pid().expect("engine pid");
    let controller = Arc::new(EngineController::new(engine.api()));
    controller.set_state(EngineState::Running);
    controller.register_binary(EngineBinary {
        path: bin.clone(),
        sha256: bin_sha.clone(),
    });
    controller.set_rebuild_delays(&[Duration::from_millis(20)]);
    // The adopted process records the management API port a rebuild must reuse.
    controller.adopt_engine(engine, "boot").await;

    let spec = build_outbound(
        &ProxyConfig {
            protocol: ProxyProtocol::Vless,
            server: "127.0.0.1".into(),
            port: free_port(),
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: BTreeMap::new(),
            credentials: Credentials {
                values: [("id".into(), "00000000-0000-4000-8000-000000000007".into())]
                    .into_iter()
                    .collect(),
            },
        },
        b"rebuild-master",
    )
    .expect("spec");
    let attach = GatewayAttach::new(controller.clone(), spec.clone());
    let profile = proxied_profile();
    let manifest = mien_core::fingerprint::load_pinned_manifest().expect("manifest");
    let supervisor = RuntimeSupervisor::new(&root);
    let runtime_id = format!("rt-{}", profile.id.0);
    let request = StartProfile {
        profile: &profile,
        binary: kernel.clone(),
        binary_sha256: kernel_sha,
        manifest: &manifest,
        data_root: root.clone(),
        sandbox_kind: "none".into(),
        sandbox: unsandboxed_server_gate(),
        proxy: Some(&attach),
        stop_timeout: Duration::from_secs(2),
        restart: RestartPolicy::none(),
        persona_confirmed: true,
    };
    let started = request
        .start(&supervisor, &runtime_id)
        .await
        .expect("start");
    assert_eq!(started.snapshot.state, RuntimeState::Running);
    let proxy_port = started.snapshot.proxy_port.expect("proxy port");
    let kernel_pid = started.snapshot.pid.expect("kernel pid");
    assert!(
        process_belongs_to(kernel_pid, &kernel, &runtime_id),
        "the live kernel must be attributable to this runtime"
    );
    let binding = controller.binding(&runtime_id).expect("binding");
    assert_eq!(binding.proxy_port, proxy_port);

    // Kill the engine the way an OS-level crash would.
    unsafe { libc::kill(engine_pid as i32, libc::SIGKILL) };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    // A killed child whose handle is still held reads as alive through
    // `kill(pid, 0)` until it is reaped, so the closed management API port is
    // the observable proof that the engine exited.
    while TcpStream::connect(("127.0.0.1", api_port)).await.is_ok()
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        TcpStream::connect(("127.0.0.1", api_port)).await.is_err(),
        "the engine did not exit"
    );

    // Fail closed: the runtime's only egress (its loopback inbound) is gone,
    // while the kernel itself keeps running.
    assert!(
        TcpStream::connect(("127.0.0.1", proxy_port)).await.is_err(),
        "the proxy inbound must not accept traffic after the engine crash"
    );
    assert!(process_alive(kernel_pid));
    controller.fail_closed();
    assert_eq!(controller.state(), EngineState::Failed);
    assert!(
        supervisor.state(&runtime_id).expect("record").state == RuntimeState::Running,
        "the live kernel keeps its state during recovery"
    );

    // Bounded rebuild on the same management API port.
    controller.rebuild().await.expect("bounded rebuild");
    assert_eq!(controller.state(), EngineState::Running);
    let rebuilt_api = api::GrpcXrayApi::connect(([127, 0, 0, 1], api_port).into())
        .await
        .expect("rebuilt API");
    let outbounds = rebuilt_api.list_outbounds().expect("outbounds");
    assert!(
        outbounds.iter().any(|outbound| outbound.tag == spec.tag),
        "the shared outbound was not replayed"
    );
    let inbounds = rebuilt_api.list_inbounds().expect("inbounds");
    assert!(
        inbounds
            .iter()
            .any(|inbound| inbound.tag == binding.inbound_tag),
        "the runtime inbound was not recreated"
    );
    let rules = rebuilt_api.list_rules().expect("rules");
    assert!(
        rules.iter().any(|rule| rule.tag == binding.rule_tag),
        "the runtime rule was not replayed"
    );
    assert_eq!(
        controller.ref_count(&spec.key),
        1,
        "the binding was not lost"
    );

    // The kernel kept running and its original port serves again.
    assert!(process_alive(kernel_pid));
    assert!(process_belongs_to(kernel_pid, &kernel, &runtime_id));
    assert_eq!(
        supervisor.state(&runtime_id).expect("record").proxy_port,
        Some(proxy_port),
        "the kernel must keep its original proxy port"
    );
    assert!(
        TcpStream::connect(("127.0.0.1", proxy_port)).await.is_ok(),
        "the rebuilt inbound must accept traffic again"
    );
    assert_eq!(
        controller.binding(&runtime_id).expect("binding").proxy_port,
        proxy_port
    );

    request.stop(&supervisor, &runtime_id).await.expect("stop");
    assert!(!process_alive(kernel_pid));
}

/// VER-PROXY-022: the production watcher, not a request, notices the exit.
///
/// Killing the shared engine fails the proxied runtime's only egress closed and
/// the bounded rebuild replays the outbound, inbound and rule on the original
/// management API port; the live kernel keeps `running` and its original
/// `proxy_port` once the replay succeeds. Nothing here calls `rebuild()` or
/// restarts the control plane.
///
/// Gated on `MIEN_XRAY_BIN` like the rest of this file; the kernel is a stub
/// process because this clause is about the engine reaction, not Chromium.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_engine_exit_is_detected_and_rebuilt_without_a_request() {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(bin) = binary() else { return };
    let bin_sha = digest(&bin);
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");

    let kernel = dir.path().join("kernel");
    std::fs::write(&kernel, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
    std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let kernel_sha = digest(&kernel);

    // Production shape: the controller owns the child, one engine-wide handle
    // drives recovery, and the exit watcher is the only detector.
    let engine = EngineProcess::start(&bin, &bin_sha).await.expect("engine");
    let api_port = engine.api_port();
    let engine_pid = engine.pid().expect("engine pid");
    let controller = Arc::new(EngineController::new(engine.api()));
    controller.set_state(EngineState::Running);
    controller.register_binary(EngineBinary {
        path: bin.clone(),
        sha256: bin_sha.clone(),
    });
    controller.set_rebuild_delays(&[Duration::from_millis(20)]);
    controller.install_engine(engine).await;
    let recovery = Arc::new(GatewayAttach::recovery(controller.clone()));
    let mut exits = recovery.spawn_exit_watch();

    let spec = build_outbound(
        &ProxyConfig {
            protocol: ProxyProtocol::Vless,
            server: "127.0.0.1".into(),
            port: 1,
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: BTreeMap::new(),
            credentials: Credentials {
                values: [("id".into(), "00000000-0000-4000-8000-000000000022".into())]
                    .into_iter()
                    .collect(),
            },
        },
        b"engine-exit-master",
    )
    .expect("spec");
    let attach = GatewayAttach::new(controller.clone(), spec.clone());
    let profile = proxied_profile();
    let manifest = mien_core::fingerprint::load_pinned_manifest().expect("manifest");
    let supervisor = RuntimeSupervisor::new(&root);
    let runtime_id = format!("rt-{}", profile.id.0);
    let request = StartProfile {
        profile: &profile,
        binary: kernel.clone(),
        binary_sha256: kernel_sha,
        manifest: &manifest,
        data_root: root.clone(),
        sandbox_kind: "none".into(),
        sandbox: unsandboxed_server_gate(),
        proxy: Some(&attach),
        stop_timeout: Duration::from_secs(2),
        restart: RestartPolicy::none(),
        persona_confirmed: true,
    };
    let started = request
        .start(&supervisor, &runtime_id)
        .await
        .expect("start");
    assert_eq!(started.snapshot.state, RuntimeState::Running);
    let proxy_port = started.snapshot.proxy_port.expect("proxy port");
    let kernel_pid = started.snapshot.pid.expect("kernel pid");
    let binding = controller.binding(&runtime_id).expect("binding");

    // Kill the engine the way an OS-level crash would.
    unsafe { libc::kill(engine_pid as i32, libc::SIGKILL) };
    let outcome = tokio::time::timeout(Duration::from_secs(20), exits.recv())
        .await
        .expect("the exit watcher must report the crash without a request")
        .expect("the watcher keeps its channel");
    match outcome {
        EngineExit::Rebuilt {
            pid,
            api_port: rebuilt,
            runtimes,
        } => {
            assert_eq!(
                rebuilt,
                Some(api_port),
                "the rebuild must reuse the API port"
            );
            assert!(
                pid.is_some(),
                "a new engine process must serve the replayed resources"
            );
            assert_eq!(runtimes, vec![runtime_id.clone()]);
        }
        other => panic!("expected a bounded rebuild, got {other:?}"),
    }
    assert_eq!(controller.state(), EngineState::Running);

    // The rebuilt engine replayed the runtime's resources on the same port.
    let rebuilt = api::GrpcXrayApi::connect(([127, 0, 0, 1], api_port).into())
        .await
        .expect("rebuilt API");
    assert!(
        rebuilt
            .list_outbounds()
            .expect("outbounds")
            .iter()
            .any(|outbound| outbound.tag == spec.tag)
    );
    assert!(
        rebuilt
            .list_inbounds()
            .expect("inbounds")
            .iter()
            .any(|inbound| inbound.tag == binding.inbound_tag)
    );
    assert!(
        rebuilt
            .list_rules()
            .expect("rules")
            .iter()
            .any(|rule| rule.tag == binding.rule_tag)
    );

    let snapshot = supervisor.state(&runtime_id).expect("record");
    assert_eq!(
        snapshot.state,
        RuntimeState::Running,
        "a replayed rebuild leaves the live kernel running"
    );
    assert_eq!(
        snapshot.proxy_port,
        Some(proxy_port),
        "the kernel must keep its original proxy port"
    );
    assert!(process_alive(kernel_pid));
    assert!(process_belongs_to(kernel_pid, &kernel, &runtime_id));
    assert!(
        TcpStream::connect(("127.0.0.1", proxy_port)).await.is_ok(),
        "the rebuilt inbound must accept traffic again"
    );
    assert_eq!(
        controller.binding(&runtime_id).expect("binding").proxy_port,
        proxy_port
    );
    assert_eq!(
        controller.ref_count(&spec.key),
        1,
        "the binding was not lost"
    );

    request.stop(&supervisor, &runtime_id).await.expect("stop");
    assert!(!process_alive(kernel_pid));
}

/// VER-PROXY-022: an exhausted rebuild window settles the running runtime
/// through `stopping` to `failed` and releases its binding.
///
/// The engine starts from the real binary but every rebuild points at a path
/// that cannot spawn, so the bounded window is spent. The watcher must report
/// the affected runtime; the teardown then keeps the port lease until the
/// process group is confirmed gone and only then writes `failed`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_rebuild_window_fails_the_running_runtime() {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(bin) = binary() else { return };
    let bin_sha = digest(&bin);
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("data");
    std::fs::create_dir_all(&root).expect("data root");

    let kernel = dir.path().join("kernel");
    std::fs::write(&kernel, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
    std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let kernel_sha = digest(&kernel);

    let engine = EngineProcess::start(&bin, &bin_sha).await.expect("engine");
    let api_port = engine.api_port();
    let engine_pid = engine.pid().expect("engine pid");
    let controller = Arc::new(EngineController::new(engine.api()));
    controller.set_state(EngineState::Running);
    // The crash is real; the rebuild can never spawn.
    controller.register_binary(EngineBinary {
        path: dir.path().join("missing-xray"),
        sha256: bin_sha.clone(),
    });
    controller.set_rebuild_delays(&[
        Duration::from_millis(10),
        Duration::from_millis(10),
        Duration::from_millis(10),
    ]);
    controller.install_engine(engine).await;
    let recovery = Arc::new(GatewayAttach::recovery(controller.clone()));
    let mut exits = recovery.spawn_exit_watch();

    let spec = build_outbound(
        &ProxyConfig {
            protocol: ProxyProtocol::Vless,
            server: "127.0.0.1".into(),
            port: 1,
            transport: Transport::Tcp,
            tls: TlsSettings::default(),
            mux: MuxSettings::default(),
            options: BTreeMap::new(),
            credentials: Credentials {
                values: [("id".into(), "00000000-0000-4000-8000-000000000023".into())]
                    .into_iter()
                    .collect(),
            },
        },
        b"engine-exit-master",
    )
    .expect("spec");
    let attach = GatewayAttach::new(controller.clone(), spec);
    let profile = proxied_profile();
    let manifest = mien_core::fingerprint::load_pinned_manifest().expect("manifest");
    let supervisor = RuntimeSupervisor::new(&root);
    let runtime_id = format!("rt-{}", profile.id.0);
    let request = StartProfile {
        profile: &profile,
        binary: kernel.clone(),
        binary_sha256: kernel_sha,
        manifest: &manifest,
        data_root: root.clone(),
        sandbox_kind: "none".into(),
        sandbox: unsandboxed_server_gate(),
        proxy: Some(&attach),
        stop_timeout: Duration::from_secs(2),
        restart: RestartPolicy::none(),
        persona_confirmed: true,
    };
    let started = request
        .start(&supervisor, &runtime_id)
        .await
        .expect("start");
    assert_eq!(started.snapshot.state, RuntimeState::Running);
    let pgid = started.snapshot.pgid.expect("pgid");

    unsafe { libc::kill(engine_pid as i32, libc::SIGKILL) };
    let outcome = tokio::time::timeout(Duration::from_secs(20), exits.recv())
        .await
        .expect("the exit watcher must report the crash without a request")
        .expect("the watcher keeps its channel");
    let EngineExit::Failed {
        api_port: reported,
        runtimes,
    } = outcome
    else {
        panic!("expected an exhausted window, got {outcome:?}");
    };
    assert_eq!(reported, Some(api_port));
    assert_eq!(runtimes, vec![runtime_id.clone()]);
    assert_eq!(controller.state(), EngineState::Failed);
    assert_eq!(
        controller.rebuild_attempts_left(),
        0,
        "the bounded window is spent"
    );

    let snapshot = supervisor
        .engine_teardown(&runtime_id, Some(&*recovery), Duration::from_secs(2))
        .await
        .expect("engine teardown");
    assert_eq!(snapshot.state, RuntimeState::Failed);
    assert_eq!(
        snapshot.error_code.as_deref(),
        Some(ErrorCode::ProxyEngineCrashed.as_str())
    );
    assert_eq!(snapshot.pid, None);
    assert!(
        !snapshot.direct,
        "a failed proxy runtime never falls back to direct"
    );
    assert!(
        !process_group_alive(pgid),
        "only a confirmed process-group exit may reach `failed`"
    );
    assert!(
        controller.binding(&runtime_id).is_none(),
        "the proxy binding is released"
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

/// VER-PROXY-003: 全宿主只有一个 Xray 引擎。
///
/// 三个运行档案经同一个控制器挂到同一个引擎：两个不同 key、一个复用第一个
/// key。入站/端口/规则按档案隔离，出站按 key 共享；释放一个档案只删它自己
/// 的入站与规则，共享出站留到最后一个引用归零。
///
/// Gated on `MIEN_XRAY_BIN` like the rest of this file. The process count reads
/// the engine's own private config directory, so a second engine would be
/// visible even if it were started outside the controller.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_engine_serves_isolated_runtimes_and_shares_the_same_key_outbound() {
    let Some(bin) = binary() else { return };
    let mut engine = EngineProcess::start(&bin, &digest(&bin))
        .await
        .expect("engine");
    let controller = Arc::new(EngineController::with_fallback(engine.api(), false));
    controller.set_state(EngineState::Running);

    let spec = |credential: &str| {
        build_outbound(
            &ProxyConfig {
                protocol: ProxyProtocol::Vless,
                server: "127.0.0.1".into(),
                port: 1,
                transport: Transport::Tcp,
                tls: TlsSettings::default(),
                mux: MuxSettings::default(),
                options: BTreeMap::new(),
                credentials: Credentials {
                    values: [("id".to_owned(), credential.to_owned())]
                        .into_iter()
                        .collect(),
                },
            },
            b"proxy-e2e-003-master",
        )
        .expect("spec")
    };
    let first = spec("00000000-0000-4000-8000-000000000011");
    let second = spec("00000000-0000-4000-8000-000000000012");
    let attach_first = GatewayAttach::new(controller.clone(), first.clone());
    let attach_second = GatewayAttach::new(controller.clone(), second.clone());

    let one = attach_first.attach("rt-one").expect("rt-one");
    let two = attach_second.attach("rt-two").expect("rt-two");
    let three = attach_first.attach("rt-three").expect("rt-three");

    // 单引擎：三个档案只对应一个真实进程。
    let processes = engine_processes(engine.private_dir());
    assert_eq!(
        processes.len(),
        1,
        "one Xray engine per host, saw {processes:?}"
    );

    // 每个运行档案有独立的入站、端口与规则。
    assert_ne!(one.port, two.port, "runtime ports must be independent");
    assert_ne!(one.port, three.port, "runtime ports must be independent");
    assert_ne!(two.port, three.port, "runtime ports must be independent");
    let api = engine.api();
    // `ListInbounds`/`ListRule` only return tags; the port and the
    // inbound->outbound mapping are asserted by the `Fake` unit test, and the
    // attachment port is what the browser would be pointed at.
    let inbounds = api.list_inbounds().expect("inbounds");
    let rules = api.list_rules().expect("rules");
    for (runtime, attachment) in [("rt-one", &one), ("rt-two", &two), ("rt-three", &three)] {
        assert!(
            inbounds
                .iter()
                .any(|inbound| inbound.tag == format!("rt:{runtime}:in")),
            "{runtime}: inbound missing"
        );
        assert!(
            rules
                .iter()
                .any(|rule| rule.tag == format!("rt:{runtime}:rule")),
            "{runtime}: rule missing"
        );
        let binding = controller.binding(runtime).expect("binding");
        assert_eq!(
            binding.proxy_port, attachment.port,
            "{runtime}: binding port must match the attachment"
        );
    }

    // 相同 key 的档案共享一个出站；不同 key 不共享。
    assert_eq!(controller.ref_count(&first.key), 2);
    assert_eq!(controller.ref_count(&second.key), 1);
    let outbounds = api.list_outbounds().expect("outbounds");
    assert_eq!(
        outbounds.iter().filter(|out| out.tag == first.tag).count(),
        1,
        "the same key must have exactly one outbound"
    );
    assert_eq!(
        outbounds.iter().filter(|out| out.tag == second.tag).count(),
        1,
        "a different key must have its own outbound"
    );

    // 停止：只释放自己的入站与规则；共享出站留到最后一个引用归零。
    assert!(
        !controller.release("rt-one").expect("release rt-one"),
        "the shared outbound survives while rt-three holds it"
    );
    assert_eq!(controller.ref_count(&first.key), 1);
    assert!(
        !api.list_inbounds()
            .expect("inbounds")
            .iter()
            .any(|inbound| inbound.tag == "rt:rt-one:in"),
        "the stopped runtime's inbound must be gone"
    );
    assert!(
        !api.list_rules()
            .expect("rules")
            .iter()
            .any(|rule| rule.tag == "rt:rt-one:rule"),
        "the stopped runtime's rule must be gone"
    );
    assert!(
        api.list_outbounds()
            .expect("outbounds")
            .iter()
            .any(|outbound| outbound.tag == first.tag),
        "the shared outbound stays while another runtime holds it"
    );

    assert!(
        controller.release("rt-three").expect("release rt-three"),
        "the last holder removes the shared outbound"
    );
    assert_eq!(controller.ref_count(&first.key), 0);
    let outbounds = api.list_outbounds().expect("outbounds");
    assert!(
        !outbounds.iter().any(|outbound| outbound.tag == first.tag),
        "the shared outbound must be removed at zero references"
    );
    assert!(
        outbounds.iter().any(|outbound| outbound.tag == second.tag),
        "the other key's outbound must survive"
    );

    assert!(controller.release("rt-two").expect("release rt-two"));
    assert!(
        api.list_inbounds()
            .expect("inbounds")
            .iter()
            .all(|inbound| !inbound.tag.starts_with("rt:")),
        "no runtime inbound may remain"
    );
    assert!(
        api.list_rules()
            .expect("rules")
            .iter()
            .all(|rule| !rule.tag.starts_with("rt:")),
        "no runtime rule may remain"
    );
    assert!(
        api.list_outbounds()
            .expect("outbounds")
            .iter()
            .all(|outbound| outbound.tag == "block"),
        "no runtime outbound may remain"
    );

    // `stop()` also removes the private directory, which can race the log
    // writer that is being aborted; the resource assertions above are the
    // subject here, so kill the process and let `Drop` clean the directory.
    engine.force_kill().await.expect("engine stop");
}

/// 列出以 `private_dir` 为配置目录的进程；引擎的 argv 只有 `run` 和
/// `-config=<private_dir>/bootstrap.json`，因此这是“同一个引擎”的直接证据。
#[cfg(unix)]
fn engine_processes(private_dir: &Path) -> Vec<String> {
    let output = Command::new("ps")
        .args(["-axww", "-o", "pid=,args="])
        .output()
        .expect("ps");
    assert!(
        output.status.success(),
        "ps failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let needle = private_dir.display().to_string();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .map(str::to_owned)
        .collect()
}
