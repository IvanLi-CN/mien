//! 真实内核下，关闭窗口（`Browser.close`，即用户关窗）不得重开。
//!
//! 需要 `MIEN_KERNEL_BIN`；未设置时显式跳过并打印原因。

#![cfg(target_os = "macos")]

use futures_util::{SinkExt, StreamExt};
use mien_core::domain::profile::ProfileId;
use mien_core::runtime::{RestartPolicy, RuntimeOptions, RuntimeState, RuntimeSupervisor};
use std::{
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

const KERNEL_SHA256: &str = "d918c691ce56648bc555f8f399c29fc83eb02224165a086491688d01707170cb";
const SKIP_MESSAGE: &str = "skipped: MIEN_KERNEL_BIN not set";

fn kernel() -> Option<PathBuf> {
    let Some(value) = env::var_os("MIEN_KERNEL_BIN") else {
        eprintln!("{SKIP_MESSAGE}");
        return None;
    };
    let path = PathBuf::from(value);
    assert!(path.is_file(), "MIEN_KERNEL_BIN is not a file");
    Some(path)
}

fn options(binary: &Path, root: &Path, runtime_id: &str) -> RuntimeOptions {
    let mut options = RuntimeOptions::new(
        runtime_id,
        ProfileId::new(),
        binary,
        KERNEL_SHA256,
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
    options.direct = true;
    options.automation_api = true;
    options.restart = RestartPolicy::bounded();
    options.launch_args = vec![
        "--window-size=800,600".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-networking".into(),
        "--disable-gpu".into(),
    ];
    options
}

async fn wait_until<F>(mut check: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 最小 HTTP/1.1 GET，只读 loopback 的 CDP discovery 端点。
///
/// CDP 不保证关闭连接，所以按 `Content-Length` 分帧；读到 EOF 会一直等。
async fn http_get(url: &str) -> Option<String> {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    let mut stream = tokio::net::TcpStream::connect(authority).await.ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    stream.flush().await.ok()?;

    let mut response = Vec::new();
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        if let Some(index) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&response[..index]).into_owned();
            let body = &response[index + 4..];
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if body.len() >= length {
                return Some(String::from_utf8_lossy(&body[..length]).into_owned());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        let mut chunk = [0u8; 4096];
        let read = tokio::time::timeout(TIMEOUT, stream.read(&mut chunk))
            .await
            .ok()?
            .ok()?;
        if read == 0 {
            return None;
        }
        response.extend_from_slice(&chunk[..read]);
    }
}

/// 关闭唯一窗口（`Target.closeTarget`）：macOS 上主进程会留下，渲染进程退出。
/// 这与点红色按钮等价，区别于 `Browser.close`（退出整个应用）。
async fn close_last_window_through_cdp(port: u16) -> bool {
    let Some(body) = http_get(&format!("http://127.0.0.1:{port}/json")).await else {
        return false;
    };
    let Ok(targets) = serde_json::from_str::<serde_json::Value>(&body) else {
        return false;
    };
    let Some(page_id) = targets.as_array().and_then(|list| {
        list.iter().find_map(|target| {
            (target.get("type").and_then(serde_json::Value::as_str) == Some("page"))
                .then(|| target.get("id")?.as_str())
                .flatten()
        })
    }) else {
        return false;
    };

    let Some(version_body) = http_get(&format!("http://127.0.0.1:{port}/json/version")).await
    else {
        return false;
    };
    let Ok(version) = serde_json::from_str::<serde_json::Value>(&version_body) else {
        return false;
    };
    let Some(url) = version
        .get("webSocketDebuggerUrl")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Ok((mut stream, _)) = tokio_tungstenite::connect_async(url.to_owned()).await else {
        return false;
    };
    let request = serde_json::json!({
        "id": 1,
        "method": "Target.closeTarget",
        "params": { "targetId": page_id },
    });
    if stream
        .send(Message::Text(request.to_string().into()))
        .await
        .is_err()
    {
        return false;
    }
    let _ = stream.next().await;
    true
}

/// 用 `Browser.close` 关闭浏览器：这正是用户关窗走的路径。
async fn close_through_cdp(port: u16) -> bool {
    let Some(body) = http_get(&format!("http://127.0.0.1:{port}/json/version")).await else {
        return false;
    };
    let Ok(version) = serde_json::from_str::<serde_json::Value>(&body) else {
        return false;
    };
    let Some(url) = version
        .get("webSocketDebuggerUrl")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Ok((mut stream, _)) = tokio_tungstenite::connect_async(url.to_owned()).await else {
        return false;
    };
    let request = serde_json::json!({"id": 1, "method": "Browser.close"});
    if stream
        .send(Message::Text(request.to_string().into()))
        .await
        .is_err()
    {
        return false;
    }
    let _ = stream.next().await;
    true
}

/// 用户点红色按钮（关闭最后一个窗口）后，主进程在 macOS 上仍然存活；
/// Mien 必须识别"没有渲染进程了"并结束运行时（REQ-RUNTIME-021）。
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_last_window_ends_the_runtime() {
    let Some(binary) = kernel() else { return };
    assert_eq!(std::env::consts::OS, "macos");
    let root = std::env::temp_dir().join(format!("mien-window-last-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("root");
    let supervisor = RuntimeSupervisor::new(&root);

    let running = supervisor
        .start(options(&binary, &root, "last"))
        .await
        .expect("real kernel start");
    assert_eq!(running.state, RuntimeState::Running);
    let port = running.cdp_port.expect("cdp port");
    let pgid = running.pgid.expect("pgid");

    // 关闭唯一窗口：主进程留下，渲染进程退出。
    assert!(
        close_last_window_through_cdp(port).await,
        "Target.closeTarget was not delivered"
    );

    // 运行时要先停机再落终态，给足关闭窗口。
    wait_until(|| {
        supervisor
            .state("last")
            .is_some_and(|snapshot| snapshot.state == RuntimeState::Stopped)
    })
    .await;

    let after = supervisor.state("last").expect("snapshot");
    eprintln!(
        "last-window: state={:?} exit={:?} error={:?}",
        after.state, after.exit_code, after.error_code
    );
    assert_eq!(
        after.state,
        RuntimeState::Stopped,
        "closing the last window must end the runtime, not leave it running"
    );

    let _ = std::fs::remove_dir_all(&root);
    let _ = pgid;
}

/// 关窗后必须是 `stopped`，且不得重开。
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_real_window_does_not_reopen_it() {
    let Some(binary) = kernel() else { return };
    assert_eq!(std::env::consts::OS, "macos");
    let root = std::env::temp_dir().join(format!("mien-window-close-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("root");
    let supervisor = RuntimeSupervisor::new(&root);

    let running = supervisor
        .start(options(&binary, &root, "close"))
        .await
        .expect("real kernel start");
    assert_eq!(running.state, RuntimeState::Running);
    let port = running.cdp_port.expect("cdp port");

    assert!(
        close_through_cdp(port).await,
        "Browser.close was not delivered"
    );

    wait_until(|| {
        supervisor
            .state("close")
            .is_some_and(|snapshot| snapshot.state == RuntimeState::Stopped)
    })
    .await;

    let settled = supervisor.state("close").expect("snapshot");
    eprintln!(
        "close: state={:?} exit={:?} error={:?}",
        settled.state, settled.exit_code, settled.error_code
    );

    // 有界重启首个延迟是 1s；等过它。
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let after = supervisor.state("close").expect("after snapshot");
    assert_eq!(
        after.state,
        RuntimeState::Stopped,
        "closing the window must not restart it (state was {:?}, exit {:?}, error {:?})",
        after.state,
        after.exit_code,
        after.error_code
    );
    assert!(after.pid.is_none(), "a new process must not be spawned");

    let starts = supervisor
        .events()
        .into_iter()
        .filter(|event| event.payload.runtime_id == "close" && event.kind == "runtime.starting")
        .count();
    assert_eq!(starts, 1, "the kernel must be spawned exactly once");

    let _ = std::fs::remove_dir_all(&root);
}
