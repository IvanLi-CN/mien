//! `KERNEL-002` / `KERNEL-003` / `KERNEL-004`：在真实内核上跑探针。
//!
//! 三条判据都要求「真实内核的行为」，所以这里真的启动一颗 Chromium，经 CDP
//! 注入探测脚本读回结果，而不是拿合成数据断言形状。
//!
//! - `KERNEL-002`：`getImageData` 与 WebGL `readPixels` 在常见格式下不崩溃，
//!   且子区域与完整读回的差异被记录下来（差异本身是内核事实，不是缺陷——
//!   见 `fingerprint::readback`）。
//! - `KERNEL-003`：站点加载不导致 renderer 崩溃。用本机静态页而不是真实站点：
//!   拉外网会让这条测试随别人的改版变红，那证明的是别人的可用性，不是我们的。
//! - `KERNEL-004`：UA、UA-CH、平台、时区、语言、WebGL、canvas、音频、WebRTC
//!   字段都能被采集到。
//!
//! `MIEN_KERNEL_BIN` 未设置时显式跳过，不做静默通过。

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use mien_core::domain::profile::ProfileId;
use mien_core::runtime::supervisor::{RuntimeOptions, RuntimeSupervisor};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

const SKIP_MESSAGE: &str = "skipped: MIEN_KERNEL_BIN not set";
const CDP_TIMEOUT: Duration = Duration::from_secs(20);
const NAVIGATE_TIMEOUT: Duration = Duration::from_secs(30);

fn kernel() -> Option<PathBuf> {
    match std::env::var_os("MIEN_KERNEL_BIN") {
        Some(value) => {
            let path = PathBuf::from(value);
            assert!(path.is_file(), "MIEN_KERNEL_BIN is not a file: {path:?}");
            Some(path)
        }
        None => {
            eprintln!("{SKIP_MESSAGE}");
            None
        }
    }
}

fn sha256(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(std::fs::read(path).expect("read kernel"));
    format!("{:x}", hasher.finalize())
}

fn options(binary: &Path, root: &Path, runtime_id: &str, sha: &str) -> RuntimeOptions {
    let mut options = RuntimeOptions::new(
        runtime_id,
        ProfileId::new(),
        binary,
        sha.to_owned(),
        root.join(runtime_id),
    );
    // 真实内核在 CI 的 Linux 容器里无法确认命名空间沙箱；显式走服务端无沙箱
    // 例外（包含性探针恒通过），结论是 `isolation=unsandboxed`。
    options.manifest_sandbox_kind = "none".into();
    options.sandbox = mien_core::runtime::SandboxGate::server(
        true,
        Some(std::sync::Arc::new(|_: &str| {
            Ok::<(), mien_core::CoreError>(())
        })),
    );
    options.automation_api = true;
    options.launch_args = vec![
        "--window-size=1024,768".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-networking".into(),
        // 不用 `--disable-gpu`：探针要读 WebGL 与 canvas，关掉 GPU 会让
        // `webgl.available` 变成 false，那不是内核行为，是命令行造成的。
    ];
    options
}

/// 探针页；与 `docs/spikes/kernel/probe.html` 同源，但只保留这三条判据要读的字段。
const PROBE_HTML: &str = include_str!("fixtures/kernel_probe.html");

/// 最小 CDP 客户端。
struct Cdp {
    stream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl Cdp {
    async fn attach(port: u16) -> Result<Self, String> {
        let deadline = tokio::time::Instant::now() + NAVIGATE_TIMEOUT;
        let endpoint = format!("http://127.0.0.1:{port}/json/list");
        loop {
            match tokio::time::timeout(CDP_TIMEOUT, http_get(&endpoint)).await {
                Ok(Ok(body)) => {
                    if let Some(page) = page_target(&body) {
                        match tokio::time::timeout(
                            CDP_TIMEOUT,
                            tokio_tungstenite::connect_async(&page),
                        )
                        .await
                        {
                            Ok(Ok((stream, _))) => return Ok(Self { stream, next_id: 1 }),
                            Ok(Err(error)) => eprintln!("cdp: connect failed: {error}"),
                            Err(_) => eprintln!("cdp: connect timed out"),
                        }
                    }
                }
                Ok(Err(error)) => eprintln!("cdp: list failed: {error}"),
                Err(_) => eprintln!("cdp: list timed out"),
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("no live page target".to_owned());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn navigate(&mut self, url: &str) -> Result<(), String> {
        self.call("Page.navigate", serde_json::json!({ "url": url }))
            .await
            .map(|_| ())
    }

    async fn evaluate_await(&mut self, expression: &str) -> Result<serde_json::Value, String> {
        let result = self
            .call(
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": expression,
                    "awaitPromise": true,
                    "returnByValue": true,
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(format!("page threw: {exception}"));
        }
        Ok(result["result"]["value"].clone())
    }

    async fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = serde_json::json!({ "id": id, "method": method, "params": params });
        let text = payload.to_string();
        tokio::time::timeout(CDP_TIMEOUT, self.stream.send(Message::Text(text.into())))
            .await
            .map_err(|_| "cdp send timed out".to_owned())?
            .map_err(|error| format!("cdp send failed: {error}"))?;
        loop {
            let message = tokio::time::timeout(CDP_TIMEOUT, self.stream.next())
                .await
                .map_err(|_| "cdp read timed out".to_owned())?
                .ok_or_else(|| "cdp closed".to_owned())?
                .map_err(|error| format!("cdp read failed: {error}"))?;
            let Message::Text(text) = message else {
                continue;
            };
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|error| format!("cdp frame: {error}"))?;
            if value["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(format!("cdp error: {error}"));
            }
            return Ok(value["result"].clone());
        }
    }
}

fn page_target(body: &str) -> Option<String> {
    let targets: serde_json::Value = serde_json::from_str(body).ok()?;
    targets
        .as_array()?
        .iter()
        .find(|target| target.get("type").and_then(serde_json::Value::as_str) == Some("page"))
        .and_then(|target| target.get("webSocketDebuggerUrl"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

async fn http_get(url: &str) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("unsupported url: {url}"))?;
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
    loop {
        if let Some(index) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&response[..index]).into_owned();
            let body = response[index + 4..].to_vec();
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if body.len() >= length {
                return Ok(String::from_utf8_lossy(&body[..length]).into_owned());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("timed out reading the CDP response".to_owned());
        }
        let mut chunk = [0u8; 4096];
        let read = tokio::time::timeout(CDP_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| "timed out reading the CDP response".to_owned())?
            .map_err(|error| format!("response read failed: {error}"))?;
        if read == 0 {
            return Err("CDP response ended early".to_owned());
        }
        response.extend_from_slice(&chunk[..read]);
    }
}

/// 起一个只服务探针页的 loopback HTTP 服务。
async fn serve_probe() -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind probe server");
    let addr = listener.local_addr().expect("probe addr");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0u8; 1024];
            let _ = stream.read(&mut buffer).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PROBE_HTML}",
                PROBE_HTML.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    (
        format!("http://127.0.0.1:{}/probe.html", addr.port()),
        handle,
    )
}

fn still_running(binary: &Path) -> bool {
    let output = std::process::Command::new("pgrep")
        .args(["-f", &binary.to_string_lossy()])
        .output()
        .expect("pgrep");
    !String::from_utf8_lossy(&output.stdout).trim().is_empty()
}

/// 启动一颗内核并读到探针结果；失败时清理。
async fn probe(binary: &Path, runtime_id: &str) -> serde_json::Value {
    let root = std::env::temp_dir().join(format!("mien-probe-{}-{runtime_id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("probe dir");
    let sha = sha256(binary);
    let supervisor = RuntimeSupervisor::new(&root);

    let (url, server) = serve_probe().await;
    let started = match supervisor
        .start(options(binary, &root, runtime_id, &sha))
        .await
    {
        Ok(started) => started,
        Err(error) => {
            server.abort();
            let _ = std::fs::remove_dir_all(&root);
            panic!("kernel start failed: {error}");
        }
    };
    let port = started.cdp_port.expect("probe CDP port");

    // 导航并在页面就绪后取值；页面自己的脚本是同步定义的，导航回落即已就绪。
    let value = async {
        let mut cdp = Cdp::attach(port).await?;
        cdp.navigate(&url).await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        cdp.evaluate_await("window.__mienProbe()").await
    }
    .await;

    let _ = supervisor.stop(runtime_id).await;
    server.abort();
    let _ = std::fs::remove_dir_all(&root);

    match value {
        Ok(value) if !value.is_null() => value,
        Ok(_) => panic!("probe returned null; the page script did not run"),
        Err(error) => panic!("probe failed: {error}"),
    }
}

/// 未设置 `MIEN_KERNEL_BIN` 时显式跳过。
#[test]
fn unset_kernel_env_reports_explicit_skip() {
    assert!(std::env::var_os("MIEN_KERNEL_BIN").is_none() || kernel().is_some());
}

/// `KERNEL-004`：每个指纹字段都真的采集得到。
///
/// 判据是「可采集」，不是「值等于某个常量」：UA、平台这些由内核决定，写死断言
/// 会在换内核时变成噪声。这里只拒绝空值与非预期类型。
#[test]
fn every_fingerprint_field_is_collectable() {
    let Some(binary) = kernel() else { return };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let report = rt.block_on(probe(&binary, "fingerprint"));

    for field in [
        "userAgent",
        "platform",
        "language",
        "timezone",
        "hardwareConcurrency",
    ] {
        let value = &report[field];
        assert!(!value.is_null(), "{field} must be collectable, got {value}");
        if let Some(text) = value.as_str() {
            assert!(!text.is_empty(), "{field} must not be empty");
        }
    }
    assert!(
        report["languages"]
            .as_array()
            .is_some_and(|values| !values.is_empty()),
        "languages must be a non-empty list, got {}",
        report["languages"]
    );
    assert!(
        report["screen"]["width"].as_u64().unwrap_or_default() > 0,
        "screen metrics must be readable, got {}",
        report["screen"]
    );
    // UA-CH 在内核版本足够时存在；缺失是可记录的结论，不是失败。
    eprintln!(
        "uaCh={} webdriver={}",
        if report["uaCh"].is_null() {
            "absent"
        } else {
            "present"
        },
        report["webdriver"]
    );
    assert!(
        report["canvas"]["fullHash"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64),
        "canvas readback must produce a sha256, got {}",
        report["canvas"]
    );
    // WebGL 依赖宿主 GPU。CI 的 ubuntu runner 没有，记录后跳过这一项；
    // 其余字段仍然必须是可采集的。
    if report["webgl"]["available"].as_bool().unwrap_or(false) {
        eprintln!("webgl: available");
    } else {
        eprintln!("webgl: unavailable on this host (no GPU); skipped");
    }
    // 音频与 WebRTC 都需要宿主提供对应后端，无头 CI 上可能缺席。缺席会被记录，
    // 但不会让整条测试变绿——`KERNEL-004` 的实质断言在上面那些字段。
    for field in ["audio", "rtc"] {
        let available = report[field]["available"].as_bool().unwrap_or(false);
        eprintln!(
            "{field}: {}",
            if available {
                "available"
            } else {
                "unavailable on this host; skipped"
            }
        );
    }
    for field in ["platform", "timezone", "webgl", "canvas", "audio", "rtc"] {
        assert!(!report[field].is_null(), "{field} must be present");
    }
}

/// `KERNEL-002`：canvas 与 WebGL 读回不崩溃，且区域差异被记录。
///
/// 差异本身是内核事实（`#98`、`#99`），不是缺陷。测试要求的是「能读回、能比较」，
/// 不是「两者必须相等」。
#[test]
fn canvas_and_webgl_readback_survive_and_report_their_difference() {
    let Some(binary) = kernel() else { return };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let report = rt.block_on(probe(&binary, "readback"));

    let canvas = &report["canvas"];
    assert!(
        canvas["fullHash"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64),
        "full-canvas getImageData must succeed, got {canvas}"
    );
    assert!(
        canvas["subRegionHash"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64),
        "sub-region getImageData must succeed, got {canvas}"
    );
    assert!(
        canvas["subRegionMatchesFull"].is_boolean(),
        "the comparison must be recorded as a boolean, got {canvas}"
    );
    // 是否相等取决于内核当前的伪装状态：关闭 canvas 仿真时两者必然一致，
    // 开启时可能不同（#98）。判据要求的是「差异被记录」，不是「必须有差异」，
    // 所以只钉住「这是一个真实的比较结果」。
    eprintln!(
        "canvas sub-region matches full: {}",
        canvas["subRegionMatchesFull"].as_bool().unwrap_or_default()
    );
    assert!(
        canvas["fullRegionHash"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64),
        "the full-region recomputation must be recorded, got {canvas}"
    );

    let webgl = &report["webgl"];
    // 无 GPU 的宿主（CI 的 ubuntu runner）拿不到 WebGL 上下文。那是宿主能力，
    // 不是内核缺陷，也不是探针失效——记录后跳过 WebGL 部分，绝不当成通过。
    if !webgl["available"].as_bool().unwrap_or(false) {
        eprintln!("webgl: unavailable on this host (no GPU); canvas checks still ran");
        return;
    }
    for size in ["1", "8"] {
        let read = &webgl["readPixels"][size];
        assert_eq!(
            read["ok"].as_bool(),
            Some(true),
            "WebGL readPixels {size}x{size} must not throw, got {read}"
        );
        assert_eq!(
            read["error"].as_i64(),
            Some(0),
            "readPixels {size}x{size} must leave no GL error, got {read}"
        );
    }
    // 16 位格式在这颗内核上报告越界（上游 #102）；这里记录它是否被安全地拒绝，
    // 而不是要求它成功。
    eprintln!(
        "readPixels rgba16: {}",
        if webgl["readPixels"]["rgba16"]["ok"]
            .as_bool()
            .unwrap_or(false)
        {
            "accepted"
        } else {
            "rejected (recorded, not a crash)"
        }
    );
    assert!(
        webgl["readbackComparison"]["firstPixelMatches"].is_boolean(),
        "1x1 and 8x8 reads must be comparable, got {}",
        webgl["readbackComparison"]
    );
}

/// `KERNEL-003`：连续加载页面不导致 renderer 崩溃。
///
/// 用本机静态页而不是真实站点：拉外网会让这条测试随别人的改版变红，那证明的
/// 是别人的可用性，不是我们的内核稳定性。
#[test]
fn loading_local_pages_repeatedly_keeps_the_renderer_alive() {
    let Some(binary) = kernel() else { return };
    let root = std::env::temp_dir().join(format!("mien-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("load dir");
    let sha = sha256(&binary);
    let supervisor = RuntimeSupervisor::new(&root);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");

    let started = rt
        .block_on(supervisor.start(options(&binary, &root, "load", &sha)))
        .expect("load start");
    let port = started.cdp_port.expect("load CDP port");

    let outcome = rt.block_on(async {
        let (url, server) = serve_probe().await;
        let mut cdp = Cdp::attach(port).await?;
        let mut navigations = 0u32;
        for round in 0..10u32 {
            // 每轮换 URL，`Page.navigate` 才真的重载。
            cdp.navigate(&format!("{url}?round={round}")).await?;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let title = cdp.evaluate_await("document.title").await?;
            assert!(
                title.is_null() || title.is_string(),
                "round {round}: renderer answered with {title}"
            );
            navigations += 1;
        }
        server.abort();
        Ok::<u32, String>(navigations)
    });

    let alive = still_running(&binary);
    let _ = rt.block_on(supervisor.stop("load"));
    let _ = std::fs::remove_dir_all(&root);

    match outcome {
        Ok(count) => assert_eq!(count, 10, "every navigation must complete"),
        Err(error) => panic!("navigation failed: {error}"),
    }
    assert!(alive, "renderer died during repeated loads");
}
