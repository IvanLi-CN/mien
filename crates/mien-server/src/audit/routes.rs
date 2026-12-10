//! `GET /api/v1/audit/events` 的处理函数。
//!
//! 顺序固定：认证（中间件 401）→ scope（403）→ 查询校验（422）→ 存储。
//! 因此未认证时即使游标非法也先得到 401。

use axum::Router;
use axum::extract::{Extension, State};
use axum::http::Uri;
use axum::response::Response;
use axum::routing::get;

use super::{SCOPE_READ, parse_list_query};
use crate::RequestId;
use crate::auth::Principal;
use crate::profiles::ok;
use crate::request::{query_map, require_scope};
use crate::state::AppState;

/// 全部 `/api/v1/audit*` 路由。
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/audit/events", get(list))
}

async fn list(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Extension(request_id): Extension<RequestId>,
    uri: Uri,
) -> Response {
    if let Err(error) = require_scope(&principal, SCOPE_READ) {
        return error.into_response(&request_id);
    }
    let query = match query_map(&uri).and_then(|params| parse_list_query(&params)) {
        Ok(query) => query,
        Err(error) => return error.into_response(&request_id),
    };
    match super::list(&state, query).await {
        Ok(page) => ok(&page),
        Err(error) => error.into_response(&request_id),
    }
}
