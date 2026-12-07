//! `/api/v1` 路由装配。
//!
//! 认证门禁由 [`crate::router`] 统一安装；本模块只声明端点与处理函数，不重复
//! 认证逻辑。公开白名单由 [`crate::auth::enforce`] 依据方法与路径判定。

use axum::Router;
use axum::routing::{delete, get, post};

use crate::auth;
use crate::state::AppState;

/// 认证端点：`login` 公开，其余仅 Cookie 会话可用。
pub fn auth_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/auth/session", get(auth::session_info))
        .route("/api/v1/auth/password", post(auth::change_password))
}

/// Token 端点：全部要求 `tokens.manage`（由认证门禁统一检查）。
pub fn token_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/tokens",
            get(crate::tokens::list).post(crate::tokens::create),
        )
        .route("/api/v1/tokens/{token_id}", delete(crate::tokens::revoke))
}

/// 档案与运行时端点（T24）。认证与授权由全局门禁与处理函数共同保证。
pub fn profile_routes() -> Router<AppState> {
    crate::profiles::routes::routes()
}

/// 代理配置端点（T26）：CRUD、分享链接导入与代理检查。
pub fn proxy_routes() -> Router<AppState> {
    crate::proxies::routes::routes()
}

/// 内核目录端点：列出已装内核与切换新档案默认内核。
pub fn kernel_routes() -> Router<AppState> {
    crate::kernels::routes()
}

/// 运行时契约快照。
///
/// 与 `docs/contracts/openapi.yaml` 是同一份文档：快照由
/// `bun run contracts:generate` 产出，`contracts:check` 拒绝任何漂移。
/// 内嵌而不是启动时解析，服务端因此不需要 YAML 依赖。
const OPENAPI_JSON: &str = include_str!("../../../docs/contracts/generated/openapi.json");

async fn openapi_document() -> ([(axum::http::HeaderName, &'static str); 1], &'static str) {
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        OPENAPI_JSON,
    )
}

/// 公开的契约端点；公开白名单在 [`crate::auth`] 里声明。
pub fn openapi_routes() -> Router<AppState> {
    Router::new().route("/api/v1/openapi.json", get(openapi_document))
}

/// 部署只读状态（`UI-017`）。
pub fn settings_routes() -> Router<AppState> {
    crate::settings::routes()
}

/// 事件频道（T25）：一次性票据与 WebSocket 升级。
///
/// 升级端点在认证门禁中属于公开白名单，因为它自己校验 Origin 与票据/Cookie，
/// 且不能接受 Bearer 长效 Token；票据端点仍按 `events.read` scope 授权。
pub fn event_routes() -> Router<AppState> {
    crate::events::routes()
}
