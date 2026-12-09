//! IPv6-only egress end-to-end: a proxied profile loads an IPv6-only page
//! through the product's own launch path and shared Xray engine.
//!
//! The fixture (`fixtures/network/ipv6/`) provides three IPv6-enabled
//! containers: this harness, a controlled Xray node, and a target that listens
//! only on IPv6. This test is the harness:
//!
//! ```text
//! fingerprint Chromium -> Mien loopback HTTP inbound -> shared outbound
//!   -> controlled Xray node -> freedom -> IPv6-only target
//! ```
//!
//! Discriminators, all measured:
//!
//! 1. The target binds `[::]` with `IPV6_V6ONLY`, so an IPv4 connection cannot
//!    reach it. It records the peer of every page request.
//! 2. The page, its stylesheet and its script must all arrive with the
//!    controlled node's IPv6 source. The harness's own IPv6 source never
//!    appears in the target log.
//! 3. The harness wrapper runs a packet capture on the harness-to-target pair
//!    during this test and requires zero packets. The direct control is run by
//!    the wrapper before the capture, so the capture is known to see that path.
//! 4. Chromium is the real fingerprint kernel, launched by [`StartProfile`]
//!    with `--proxy-server=http://127.0.0.1:<port>` and the Linux capability
//!    manifest. The page is driven over CDP and its title, CSS and JS are read
//!    back, so this is a rendered page, not only an HTTP status.
//!
//! What this does not prove: the product server control plane, its database or
//! its manifest admission; and it does not exercise UDP/WebRTC attempts to any
//! host other than the target. Those remain covered by their own unit and
//! canary tests. A missing environment prints an explicit skip unless
//! `MIEN_IPV6_REQUIRE=1`, which the fixture sets.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use mien_core::{
    domain::profile::{Profile, ProfileId, ProfileMode, ProfileStatus},
    fingerprint::{
        CapabilityManifest, Enforcement,
        spec::{FingerprintSpec, Platform},
        validate_spec_with_manifest,
    },
    proxy::{
        attach::GatewayAttach,
        engine::{EngineController, EngineProcess, EngineState},
        keys::{
            Credentials, MuxSettings, ProxyConfig, ProxyProtocol, TlsSettings, Transport,
            build_outbound,
        },
    },
    runtime::{
        ProxyAttach, RestartPolicy, RuntimeState, RuntimeSupervisor, SandboxGate, StartProfile,
    },
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_tungstenite::tungstenite::Message;

/// Missing environment is an explicit skip unless the fixture requires it.
const REQUIRE_ENV: &str = "MIEN_IPV6_REQUIRE";

/// One CDP round trip must not hang the test.
const CDP_TIMEOUT: Duration = Duration::from_secs(15);

/// The page and its subresources are served by a local container; this is
/// generous on a shared CI runner and still bounded.
const NAVIGATE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long to wait for the target log to contain the page and its assets.
const HITS_TIMEOUT: Duration = Duration::from_secs(30);

const RUNTIME_ID: &str = "rt-ipv6-egress";

const PAGE_TITLE: &str = "MIEN-IPV6-OK";

#[derive(Debug, Deserialize)]
struct Hit {
    peer: String,
    path: String,
    host: String,
}

struct Config {
    xray: PathBuf,
    kernel: PathBuf,
    manifest: PathBuf,
    target_url: String,
    target_authority: String,
    node: String,
    node_port: u16,
    node_id: String,
    node_source: String,
    harness_source: String,
    hits: PathBuf,
}

impl Config {
    fn load() -> Option<Self> {
        let names = [
            "MIEN_XRAY_BIN",
            "MIEN_KERNEL_BIN",
            "MIEN_IPV6_MANIFEST",
            "MIEN_IPV6_TARGET",
            "MIEN_IPV6_NODE",
            "MIEN_IPV6_NODE_PORT",
            "MIEN_IPV6_NODE_ID",
            "MIEN_IPV6_NODE_SOURCE",
            "MIEN_IPV6_HARNESS_SOURCE",
            "MIEN_IPV6_HITS",
        ];
        let missing: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| env(name).is_none())
            .collect();
        if !missing.is_empty() {
            let required = std::env::var(REQUIRE_ENV).is_ok_and(|value| value == "1");
            if required {
                panic!("missing required environment: {}", missing.join(", "));
            }
            eprintln!(
                "skipped: missing {} (set {REQUIRE_ENV}=1 to make this a failure)",
                missing.join(", ")
            );
            return None;
        }
        let target_url = env("MIEN_IPV6_TARGET").expect("checked");
        let target_authority = match authority_from_url(&target_url) {
            Some(authority) => authority,
            None => {
                let required = std::env::var(REQUIRE_ENV).is_ok_and(|value| value == "1");
                if required {
                    panic!(
                        "MIEN_IPV6_TARGET must be an http:// URL with an authority: {target_url}"
                    );
                }
                eprintln!("skipped: MIEN_IPV6_TARGET has no authority: {target_url}");
                return None;
            }
        };
        Some(Self {
            xray: PathBuf::from(env("MIEN_XRAY_BIN").expect("checked")),
            kernel: PathBuf::from(env("MIEN_KERNEL_BIN").expect("checked")),
            manifest: PathBuf::from(env("MIEN_IPV6_MANIFEST").expect("checked")),
            target_url,
            target_authority,
            node: env("MIEN_IPV6_NODE").expect("checked"),
            node_port: env("MIEN_IPV6_NODE_PORT")
                .expect("checked")
                .parse()
                .expect("MIEN_IPV6_NODE_PORT must be a port"),
            node_id: env("MIEN_IPV6_NODE_ID").expect("checked"),
            node_source: env("MIEN_IPV6_NODE_SOURCE").expect("checked"),
            harness_source: env("MIEN_IPV6_HARNESS_SOURCE").expect("checked"),
            hits: PathBuf::from(env("MIEN_IPV6_HITS").expect("checked")),
        })
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn authority_from_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    (!authority.is_empty()).then(|| authority.to_owned())
}

fn sha256(path: &Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

fn profile(config: &Config, manifest: &CapabilityManifest) -> Profile {
    let spec = FingerprintSpec::fresh(Platform::Linux).expect("fresh linux spec");
    validate_spec_with_manifest(&spec, manifest).expect("the Linux manifest admits the spec");
    Profile {
        id: ProfileId::new(),
        name: "ipv6-egress".into(),
        status: ProfileStatus::Active,
        fingerprint: spec,
        // The product stores this for the UI; the launch is driven over CDP.
        start_url: Some(config.target_url.clone()),
        notes: None,
        kernel_version: manifest.kernel_version.clone(),
        mode: ProfileMode::Headless,
        automation_api: true,
        proxy_id: Some("ipv6-egress-node".into()),
        created_at: "2026-12-09T00:00:00Z".into(),
        updated_at: "2026-12-09T00:00:00Z".into(),
        archived_at: None,
        deleted_at: None,
        deletion_error: None,
    }
}

fn outbound(config: &Config) -> ProxyConfig {
    ProxyConfig {
        protocol: ProxyProtocol::Vless,
        server: config.node.clone(),
        port: config.node_port,
        transport: Transport::Tcp,
        tls: TlsSettings::default(),
        mux: MuxSettings::default(),
        options: Default::default(),
        credentials: Credentials {
            values: [("id".to_owned(), config.node_id.clone())]
                .into_iter()
                .collect(),
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxied_profile_reaches_an_ipv6_only_page_without_a_direct_connection() {
    let Some(config) = Config::load() else {
        return;
    };
    assert!(
        config.kernel.is_file(),
        "kernel is not a file: {:?}",
        config.kernel
    );
    assert!(
        config.xray.is_file(),
        "xray is not a file: {:?}",
        config.xray
    );

    // The Linux manifest is the one the container actually ships. The crate's
    // `pinned()` fallback embeds the macOS manifest, which is not a valid
    // sandbox declaration on Linux; this fixture states its manifest explicitly
    // instead of weakening the sandbox gate.
    let manifest = CapabilityManifest::from_path(&config.manifest).expect("linux manifest");
    let profile = profile(&config, &manifest);
    let data_root = std::env::temp_dir().join(format!("mien-ipv6-{}", std::process::id()));
    let supervisor = RuntimeSupervisor::new(&data_root);

    let engine = EngineProcess::start(&config.xray, &sha256(&config.xray))
        .await
        .expect("shared engine starts");
    let controller = Arc::new(EngineController::with_fallback(engine.api(), false));
    controller.set_state(EngineState::Running);
    let outbound = build_outbound(&outbound(&config), b"mien-ipv6-e2e-master")
        .expect("VLESS outbound is valid");
    let attach = GatewayAttach::new(controller, outbound);

    let preflight = mien_core::fingerprint::build_launch_argv_for_mode(
        &profile.fingerprint,
        &manifest,
        &data_root.join("profiles").join(&profile.id.0),
        profile.mode,
        mien_core::fingerprint::NetworkScope::Proxied,
    )
    .expect("preflight launch plan");
    println!("preflight_argv={:?}", preflight.argv);

    let request = StartProfile {
        profile: &profile,
        binary: config.kernel.clone(),
        binary_sha256: sha256(&config.kernel),
        manifest: &manifest,
        data_root: data_root.clone(),
        sandbox_kind: manifest.sandbox_kind.clone(),
        // The container's namespace probe must confirm the sandbox. No
        // unsandboxed exception is used here.
        sandbox: SandboxGate::server(false, None),
        proxy: Some(&attach),
        stop_timeout: Duration::from_secs(5),
        restart: RestartPolicy::none(),
        persona_confirmed: true,
    };
    let started = match request.start(&supervisor, RUNTIME_ID).await {
        Ok(started) => started,
        Err(error) => {
            let state = supervisor.state(RUNTIME_ID);
            let logs = supervisor
                .logs_tail(RUNTIME_ID, 80)
                .unwrap_or_else(|_| vec!["<runtime logs unavailable>".to_owned()]);
            panic!(
                "proxied profile starts: {error}; state={state:?}; kernel logs:\n{}",
                logs.join("\n")
            );
        }
    };

    assert_eq!(started.snapshot.state, RuntimeState::Running);
    assert!(!started.snapshot.direct, "the profile must not run direct");
    assert!(
        started.snapshot.proxy_port.is_some(),
        "a proxied launch must expose the loopback inbound port"
    );
    assert_eq!(
        started.launch.network.doh_mode.status,
        Enforcement::Declared,
        "DoH must be declared by the manifest and applied to the launch"
    );
    assert_eq!(
        started.launch.network.ipv6_mode.status,
        Enforcement::Declared,
        "IPv6 must be declared by the manifest and applied to the launch"
    );
    let proxy = started.proxy.as_ref().expect("proxy attachment");
    let expected_proxy_arg = format!("--proxy-server=http://127.0.0.1:{}", proxy.port);
    assert!(
        started
            .launch
            .argv
            .iter()
            .any(|argument| argument == &expected_proxy_arg),
        "the kernel argv must contain {expected_proxy_arg}; argv={:?}",
        started.launch.argv
    );
    let cdp_port = started
        .snapshot
        .cdp_port
        .expect("automation API exposes CDP");

    let mut cdp = Cdp::attach_at(cdp_port, &config.target_url)
        .await
        .expect("the kernel navigates to the IPv6-only page");
    wait_for_title(&mut cdp).await;
    wait_for_page_ready(&mut cdp).await;

    let hits = wait_for_hits(&config.hits, &config).await;
    let peers: BTreeSet<&str> = hits.iter().map(|hit| hit.peer.as_str()).collect();
    assert_eq!(
        peers,
        BTreeSet::from([config.node_source.as_str()]),
        "every target request must arrive from the controlled node; hits={hits:?}"
    );
    assert!(
        !peers.contains(config.harness_source.as_str()),
        "the harness opened a direct connection to the target: hits={hits:?}"
    );
    for path in ["/page.html", "/style.css", "/app.js"] {
        assert!(
            hits.iter().any(|hit| hit.path == path),
            "the target did not receive {path}; hits={hits:?}"
        );
    }
    for hit in &hits {
        assert!(
            hit.host.contains(config.target_authority.as_str()),
            "the target saw Host {:?}, expected it to contain {:?}",
            hit.host,
            config.target_authority
        );
    }

    println!(
        "ipv6-egress: page={PAGE_TITLE} proxy_port={} cdp_port={cdp_port} hits={} peers={peers:?}",
        proxy.port,
        hits.len()
    );

    // The measurement is complete. The compose service owns the container's
    // process group; a stop that cannot reap an orphaned kernel child is a
    // teardown concern covered by the runtime tests, not this network fixture.
    if let Err(error) = supervisor.stop(RUNTIME_ID).await {
        eprintln!("cleanup: supervisor stop reported {error}; container teardown owns the group");
    }
    if let Err(error) = attach.detach(RUNTIME_ID) {
        eprintln!("cleanup: proxy detach reported {error}");
    }
    let _ = std::fs::remove_dir_all(&data_root);
}

async fn wait_for_title(cdp: &mut Cdp) {
    let deadline = tokio::time::Instant::now() + NAVIGATE_TIMEOUT;
    loop {
        if let Ok(title) = cdp.evaluate_text("document.title").await
            && title == PAGE_TITLE
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the page title never became {PAGE_TITLE:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The title is set in `<head>`; the stylesheet and script are subresources at
/// the end of `<body>`. Wait until both have actually taken effect, not only
/// until navigation committed.
async fn wait_for_page_ready(cdp: &mut Cdp) {
    let deadline = tokio::time::Instant::now() + NAVIGATE_TIMEOUT;
    loop {
        let loaded = cdp
            .evaluate_text("document.body && document.body.dataset.loaded")
            .await
            .ok();
        let colour = cdp
            .evaluate_text("getComputedStyle(document.getElementById('marker')).color")
            .await
            .ok();
        if loaded.as_deref() == Some("true") && colour.as_deref() == Some("rgb(1, 2, 3)") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the page script or stylesheet did not take effect: loaded={loaded:?} colour={colour:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_for_hits(path: &Path, config: &Config) -> Vec<Hit> {
    let deadline = tokio::time::Instant::now() + HITS_TIMEOUT;
    loop {
        let hits = read_hits(path);
        let paths: BTreeSet<&str> = hits.iter().map(|hit| hit.path.as_str()).collect();
        if paths.contains("/page.html") && paths.contains("/style.css") && paths.contains("/app.js")
        {
            return hits;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "target hits never contained the page and its assets; hits={hits:?}, node={}, harness={}",
            config.node_source,
            config.harness_source
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn read_hits(path: &Path) -> Vec<Hit> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        // A concurrent append can leave the last line incomplete; the next
        // poll sees the complete line.
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

// ---------------------------------------------------------------------------
// CDP: minimal WebSocket client, same shape as the network canary's
// ---------------------------------------------------------------------------

struct Cdp {
    stream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl Cdp {
    /// Attach to a live page target and navigate to `url`, retrying while the
    /// kernel replaces its initial target during startup.
    async fn attach_at(port: u16, url: &str) -> Result<Self, String> {
        let deadline = tokio::time::Instant::now() + NAVIGATE_TIMEOUT;
        let endpoint = format!("http://127.0.0.1:{port}/json/list");
        loop {
            if let Some(page_url) = read_page_websocket(&endpoint).await {
                match Self::connect(page_url).await {
                    Ok(mut cdp) => {
                        if cdp.navigate(url).await.is_ok() {
                            return Ok(cdp);
                        }
                    }
                    Err(error) => eprintln!("cdp: {error}"),
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!("no live page target reached {url}"));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    async fn connect(page_url: String) -> Result<Self, String> {
        let (stream, _) = tokio_tungstenite::connect_async(page_url)
            .await
            .map_err(|error| format!("cdp connect failed: {error}"))?;
        Ok(Self { stream, next_id: 1 })
    }

    async fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"id": id, "method": method, "params": params});
        self.stream
            .send(Message::Text(request.to_string().into()))
            .await
            .map_err(|error| format!("cdp send failed: {error}"))?;
        loop {
            let next = tokio::time::timeout(CDP_TIMEOUT, self.stream.next())
                .await
                .map_err(|_| format!("cdp {method} timed out after {CDP_TIMEOUT:?}"))?;
            let message = next
                .ok_or_else(|| format!("cdp closed while awaiting {method}"))?
                .map_err(|error| format!("cdp read failed: {error}"))?;
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if value.get("id").and_then(serde_json::Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(format!("cdp {method} error: {error}"));
            }
            return Ok(value
                .get("result")
                .cloned()
                .unwrap_or(serde_json::Value::Null));
        }
    }

    async fn evaluate_value(&mut self, expression: &str) -> Result<serde_json::Value, String> {
        let response = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "awaitPromise": true,
                    "returnByValue": true,
                    "timeout": 30_000,
                }),
            )
            .await?;
        if let Some(details) = response.get("exceptionDetails") {
            let description = details
                .get("exception")
                .and_then(|value| value.get("description"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("<no description>");
            return Err(format!("page exception: {description}"));
        }
        Ok(response
            .get("result")
            .and_then(|result| result.get("value"))
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    async fn evaluate_text(&mut self, expression: &str) -> Result<String, String> {
        let value = self.evaluate_value(expression).await?;
        match value {
            serde_json::Value::String(text) => Ok(text),
            other => Ok(other.to_string()),
        }
    }

    /// Navigate once and confirm `location.href`; `attach_at` retries the
    /// whole attach when the initial target is replaced.
    async fn navigate(&mut self, url: &str) -> Result<(), String> {
        let expected = serde_json::Value::String(url.to_owned());
        for _ in 0..30 {
            let _ = self
                .call("Page.navigate", json!({"url": url, "timeout": 5_000}))
                .await;
            if let Ok(value) = self.evaluate_value("({url: location.href})").await
                && value.get("url") == Some(&expected)
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err(format!("page never reached {url}"))
    }
}

async fn read_page_websocket(endpoint: &str) -> Option<String> {
    let response = http_get(endpoint).await.ok()?;
    let targets: serde_json::Value = serde_json::from_str(&response).ok()?;
    targets
        .as_array()?
        .iter()
        .find(|target| target.get("type").and_then(serde_json::Value::as_str) == Some("page"))
        .and_then(|target| target.get("webSocketDebuggerUrl"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

async fn http_get(url: &str) -> Result<String, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "only loopback http endpoints are read".to_owned())?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    let mut stream = TcpStream::connect(authority)
        .await
        .map_err(|error| format!("connect {authority} failed: {error}"))?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("request write failed: {error}"))?;
    let mut response = Vec::new();
    let deadline = tokio::time::Instant::now() + CDP_TIMEOUT;
    let (head, mut body) = loop {
        if let Some(index) = find_head_end(&response) {
            let head = String::from_utf8_lossy(&response[..index]).into_owned();
            let body = response[index + 4..].to_vec();
            if body.len() >= content_length(&head) {
                break (head, body);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("timed out reading the CDP discovery response".to_owned());
        }
        let mut chunk = [0u8; 4096];
        let read = tokio::time::timeout(CDP_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| "timed out reading the CDP discovery response".to_owned())?
            .map_err(|error| format!("response read failed: {error}"))?;
        if read == 0 {
            return Err("CDP discovery response ended before it was complete".to_owned());
        }
        response.extend_from_slice(&chunk[..read]);
    };
    body.truncate(content_length(&head));
    let body = String::from_utf8_lossy(&body).into_owned();
    let status = head.lines().next().unwrap_or_default();
    if status.starts_with("HTTP/1.1 200") || status.starts_with("HTTP/1.0 200") {
        Ok(body)
    } else {
        Err(format!("unexpected status line: {status}"))
    }
}

fn find_head_end(response: &[u8]) -> Option<usize> {
    response.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(head: &str) -> usize {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
}
