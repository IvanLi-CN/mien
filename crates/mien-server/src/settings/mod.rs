//! 部署只读状态：`GET /api/v1/settings`（`UI-017` 的"部署限制可见"）。
//!
//! 这里只回答"这个部署长什么样"，不接受写入：查看器由环境变量控制，
//! 容量由运行时准入决定，都不是可通过 API 调参的东西。

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::state::AppState;

/// 契约 `DeploymentSettings`。
#[derive(Debug, serde::Serialize)]
struct DeploymentSettings {
    /// `desktop` 的宿主没有 HTTP 面，也没有 Token/查看器概念。
    host_kind: &'static str,
    viewer_enabled: bool,
    local_http_port: Option<u16>,
    limits: Limits,
}

#[derive(Debug, serde::Serialize)]
struct Limits {
    max_concurrent_runs: usize,
    max_body_bytes: usize,
    viewer_ttl_seconds: u64,
}

/// `GET /api/v1/settings`：部署只读状态。
async fn get_settings(State(state): State<AppState>) -> Response {
    let settings = DeploymentSettings {
        // 只有真正监听 HTTP 的宿主才叫 server；桌面端保持 desktop，
        // 于是 `local_http_port` 为 null，界面据此隐藏服务端专属项。
        host_kind: if state.listen_port().is_some() {
            "server"
        } else {
            "desktop"
        },
        // 与 `POST .../viewer` 的判定同源：界面上的"已启用"必须与端点行为一致。
        viewer_enabled: crate::profiles::routes::viewer_enabled(),
        local_http_port: state.listen_port(),
        limits: Limits {
            max_concurrent_runs: mien_core::runtime::DEFAULT_MAX_CONCURRENT_RUNTIMES,
            max_body_bytes: crate::profiles::MAX_BODY_BYTES,
            viewer_ttl_seconds: crate::profiles::viewer::VIEWER_TTL.as_secs(),
        },
    };
    Json(settings).into_response()
}

/// `/api/v1/settings` 路由。
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/settings", get(get_settings))
}
