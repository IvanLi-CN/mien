//! 审计事件查询（`REQ-API-009` 的 `auditList`）。
//!
//! 契约：`docs/contracts/openapi.yaml` 的 `auditList` 与 `AuditEvent`，以及
//! `docs/specs/control-api/SPEC.md` `REQ-API-009`。SQL 在
//! [`mien_core::storage::audit::SqliteAuditRepository`]；本模块只做传输层校验
//! （未知参数、页大小、ULID、RFC3339、游标）与出参形状。
//!
//! 排序固定 `created_at DESC, id DESC`；游标是 `(created_at, id)` 的共享编码，
//! 因此同一毫秒的多行不会跨页重复或遗漏。

pub mod routes;

use mien_core::ports::audit::{AuditEvent, AuditQuery, AuditRepository};
use mien_core::storage::audit::SqliteAuditRepository;
use mien_core::storage::{format_utc_millis, parse_rfc3339_millis};
use serde::Serialize;

use crate::cursor::Cursor;
use crate::profiles::{ApiError, DEFAULT_LIMIT, MAX_LIMIT};
use crate::state::AppState;

/// 审计读操作 scope（`auditList`）。
pub const SCOPE_READ: &str = "audit.read";

/// 已校验的列表查询。
#[derive(Debug, Clone)]
pub struct ListQuery {
    pub limit: u32,
    pub cursor: Option<Cursor>,
    pub event_type: Option<String>,
    pub profile_id: Option<String>,
    pub action: Option<String>,
    /// RFC3339 已规范化为 `YYYY-MM-DDTHH:MM:SS.sssZ`（UTC）。
    pub from: Option<String>,
    pub to: Option<String>,
}

/// `auditList` 的 200 响应体。
#[derive(Debug, Serialize)]
pub struct AuditPageView {
    pub items: Vec<AuditEvent>,
    pub next_cursor: Option<String>,
}

/// 解析查询串；未知参数、非法页大小、非法 ULID/RFC3339 与畸形游标都是 422。
///
/// # Errors
/// 上述任一校验失败。
pub fn parse_list_query(
    params: &std::collections::BTreeMap<String, String>,
) -> Result<ListQuery, ApiError> {
    let mut unknown: Vec<&String> = params
        .keys()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "limit" | "cursor" | "event_type" | "profile_id" | "action" | "from" | "to"
            )
        })
        .collect();
    unknown.sort();
    if let Some(field) = unknown.first() {
        return Err(ApiError::validation(
            field,
            "is not a supported filter for audit listing",
        ));
    }

    let limit = match params.get("limit") {
        Some(raw) => raw.parse::<u32>().map_err(|_| page_size_error())?,
        None => DEFAULT_LIMIT,
    };
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(page_size_error());
    }

    let profile_id = non_empty(params.get("profile_id"));
    if let Some(value) = &profile_id
        && !is_contract_ulid(value)
    {
        return Err(ApiError::validation("profile_id", "must be a valid ULID"));
    }

    let from = parse_bound(params.get("from"), "from")?;
    let to = parse_bound(params.get("to"), "to")?;
    if let (Some((from_millis, _)), Some((to_millis, _))) = (from.as_ref(), to.as_ref())
        && from_millis > to_millis
    {
        return Err(ApiError::validation(
            "to",
            "must not be earlier than `from`",
        ));
    }

    let cursor = match params.get("cursor") {
        Some(raw) => Some(decode_cursor(raw)?),
        None => None,
    };

    Ok(ListQuery {
        limit,
        cursor,
        event_type: non_empty(params.get("event_type")),
        profile_id,
        action: non_empty(params.get("action")),
        from: from.map(|(_, text)| text),
        to: to.map(|(_, text)| text),
    })
}

/// 页大小错误：顶层消息写明上限，`details.fields.limit` 给出字段级原因。
fn page_size_error() -> ApiError {
    let mut error = ApiError::validation(
        "limit",
        format!("must be an integer between 1 and {MAX_LIMIT}"),
    );
    error.message = format!("The page size must be an integer between 1 and {MAX_LIMIT}.");
    error
}

fn non_empty(value: Option<&String>) -> Option<String> {
    value.filter(|value| !value.is_empty()).cloned()
}

/// 契约 `profile_id` 的形状：26 个 Crockford base32 字符。
///
/// 只校验 OpenAPI 的 pattern，不额外要求 ULID 的时间前缀范围：筛选是对历史数据的
/// 精确匹配，形状合法的值应返回空页而不是 422。
fn is_contract_ulid(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|byte| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&byte))
}

/// 解析 RFC3339 边界并规范化为存储格式；返回 `(毫秒, 规范文本)`。
fn parse_bound(value: Option<&String>, field: &str) -> Result<Option<(i64, String)>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let millis = parse_rfc3339_millis(value)
        .ok_or_else(|| ApiError::validation(field, "must be an RFC 3339 date-time"))?;
    Ok(Some((millis, format_utc_millis(millis))))
}

/// 游标必须是本端点发出的 `(created_at, id)`：时间戳为规范 UTC 文本，标识为 ULID。
fn decode_cursor(raw: &str) -> Result<Cursor, ApiError> {
    let invalid = || ApiError::validation("cursor", "is not a valid page cursor");
    let cursor = Cursor::decode(raw).ok_or_else(invalid)?;
    let canonical = parse_rfc3339_millis(&cursor.key)
        .map(format_utc_millis)
        .is_some_and(|text| text == cursor.key);
    if !canonical {
        return Err(invalid());
    }
    Ok(cursor)
}

/// 读取一页审计事件。
///
/// # Errors
/// 数据库未打开或存储失败。
pub async fn list(state: &AppState, query: ListQuery) -> Result<AuditPageView, ApiError> {
    let pool = state.db().ok_or_else(ApiError::internal)?;
    let repository = SqliteAuditRepository::new(pool.clone());
    let page = repository
        .list(AuditQuery {
            limit: query.limit,
            cursor: query
                .cursor
                .map(|cursor| mien_core::ports::audit::AuditCursor {
                    created_at: cursor.key,
                    id: cursor.id,
                }),
            event_type: query.event_type,
            profile_id: query.profile_id,
            action: query.action,
            from: query.from,
            to: query.to,
        })
        .await
        .map_err(ApiError::from_core)?;
    Ok(AuditPageView {
        items: page.items,
        next_cursor: page.next_cursor.map(|cursor| {
            Cursor {
                key: cursor.created_at,
                id: cursor.id,
            }
            .encode()
        }),
    })
}
