//! SQLite 审计事件读取（`REQ-API-009` 的 `auditList`）。
//!
//! SQL 只在这里出现：传输层只传已校验的筛选与游标。排序键是 `created_at DESC,
//! id DESC`，游标用行值比较 `(created_at, id) < (?, ?)` 续读，因此同一毫秒的多行
//! 不会跨页重复或遗漏。
//!
//! 索引：`idx_audit_created` 与 `idx_audit_event_type_created`/`idx_audit_profile_created`/
//! `idx_audit_action_created` 已由 `0005_admin_credentials.sql` 建立。`EXPLAIN QUERY
//! PLAN` 显示无过滤时按 `created_at` 顺序扫描该索引、仅在毫秒相同的小组内用临时
//! B-tree 决胜 `id`；不新增迁移。

use serde_json::{Map, Value};
use sqlx::{Row, SqlitePool};

use crate::error::CoreError;
use crate::ports::audit::{AuditCursor, AuditEvent, AuditPage, AuditQuery, AuditRepository};
use crate::storage::sqlite::map_sqlx_error;

/// 单页读取上限，与 `docs/contracts/openapi.yaml#/components/parameters/Limit` 一致。
const MAX_PAGE: u32 = 200;

/// SQLite 审计事件仓储（只读）。
pub struct SqliteAuditRepository {
    pool: SqlitePool,
}

impl SqliteAuditRepository {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl AuditRepository for SqliteAuditRepository {
    async fn list(&self, query: AuditQuery) -> Result<AuditPage, CoreError> {
        let limit = i64::from(query.limit.clamp(1, MAX_PAGE));
        let mut sql = String::from(
            "SELECT id, actor, event_type, profile_id, action, target, result, request_id, \
             metadata_json, created_at FROM audit_events WHERE 1 = 1",
        );
        let mut values: Vec<&str> = Vec::new();
        if let Some(value) = query.event_type.as_deref() {
            sql.push_str(" AND event_type = ?");
            values.push(value);
        }
        if let Some(value) = query.profile_id.as_deref() {
            sql.push_str(" AND profile_id = ?");
            values.push(value);
        }
        if let Some(value) = query.action.as_deref() {
            sql.push_str(" AND action = ?");
            values.push(value);
        }
        if let Some(value) = query.from.as_deref() {
            sql.push_str(" AND created_at >= ?");
            values.push(value);
        }
        if let Some(value) = query.to.as_deref() {
            sql.push_str(" AND created_at <= ?");
            values.push(value);
        }
        if let Some(cursor) = query.cursor.as_ref() {
            sql.push_str(" AND (created_at, id) < (?, ?)");
            values.push(&cursor.created_at);
            values.push(&cursor.id);
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC LIMIT ?");

        let mut statement = sqlx::query(&sql);
        for value in values {
            statement = statement.bind(value);
        }
        let rows = statement
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        let mut items = rows
            .iter()
            .map(event_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items.last().map(|event| AuditCursor {
                created_at: event.created_at.clone(),
                id: event.id.clone(),
            })
        } else {
            None
        };
        Ok(AuditPage { items, next_cursor })
    }
}

/// 行解码；`metadata_json` 不是合法 JSON 对象时按契约回退为 `{}`。
fn event_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<AuditEvent, CoreError> {
    let metadata_json: String = row
        .try_get("metadata_json")
        .map_err(|_| CoreError::Storage)?;
    let metadata = match serde_json::from_str::<Value>(&metadata_json) {
        Ok(Value::Object(map)) => Value::Object(map),
        _ => Value::Object(Map::new()),
    };
    Ok(AuditEvent {
        id: row.try_get("id").map_err(|_| CoreError::Storage)?,
        actor: row.try_get("actor").map_err(|_| CoreError::Storage)?,
        event_type: row.try_get("event_type").map_err(|_| CoreError::Storage)?,
        profile_id: row.try_get("profile_id").map_err(|_| CoreError::Storage)?,
        action: row.try_get("action").map_err(|_| CoreError::Storage)?,
        target: row.try_get("target").map_err(|_| CoreError::Storage)?,
        result: row.try_get("result").map_err(|_| CoreError::Storage)?,
        request_id: row.try_get("request_id").map_err(|_| CoreError::Storage)?,
        metadata,
        created_at: row.try_get("created_at").map_err(|_| CoreError::Storage)?,
    })
}
