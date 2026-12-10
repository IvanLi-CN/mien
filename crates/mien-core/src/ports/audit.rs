//! 审计事件读模型与仓储端口（`REQ-API-009`，`auditList`）。
//!
//! 契约：`docs/contracts/openapi.yaml#/components/schemas/AuditEvent`。排序固定为
//! `created_at DESC, id DESC`；游标携带上一页最后一行的 `(created_at, id)` 二元组，
//! 因此同一毫秒的多行在翻页时不会重复或遗漏。
//!
//! 筛选边界：`event_type`、`profile_id`、`action` 精确匹配；`from`/`to` 是已由传输层
//! 规范化为 `YYYY-MM-DDTHH:MM:SS.sssZ` 的 UTC 文本，按字典序即按时间比较（与
//! `created_at` 的存储格式一致）。

use serde::Serialize;
use serde_json::Value;

use crate::error::CoreError;

/// 一条审计事件；`metadata` 已从 `metadata_json` 解析为对象（解析失败时为 `{}`）。
///
/// `target` 原样返回：历史行可能早于当前 `pattern` 约束，读取端不得因此报错。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditEvent {
    pub id: String,
    pub actor: String,
    pub event_type: String,
    /// 历史档案标识；档案 purge 后仍保留，未关联档案时为 `None`（序列化为 `null`）。
    pub profile_id: Option<String>,
    pub action: String,
    pub target: String,
    pub result: String,
    pub request_id: String,
    pub metadata: Value,
    pub created_at: String,
}

/// 上一页最后一行的排序位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditCursor {
    pub created_at: String,
    pub id: String,
}

/// 已校验的列表查询；`limit` 由传输层限制在 1..=200，仓储再做防御性收敛。
#[derive(Debug, Clone, Default)]
pub struct AuditQuery {
    pub limit: u32,
    pub cursor: Option<AuditCursor>,
    pub event_type: Option<String>,
    pub profile_id: Option<String>,
    pub action: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// 一页审计事件；`next_cursor` 只在仍有后续行时给出。
#[derive(Debug, Clone)]
pub struct AuditPage {
    pub items: Vec<AuditEvent>,
    pub next_cursor: Option<AuditCursor>,
}

/// 审计事件只读仓储。
pub trait AuditRepository: Send + Sync {
    /// 按 `created_at DESC, id DESC` 读取一页。
    ///
    /// # Errors
    /// 存储不可读或繁忙。
    fn list(&self, query: AuditQuery) -> impl Future<Output = Result<AuditPage, CoreError>> + Send;
}
