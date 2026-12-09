//! 档案与运行时 REST 端点（T24）。
//!
//! 契约：`docs/contracts/openapi.yaml` 的 `profiles*` 操作与
//! `docs/specs/{control-api,profile-management,browser-runtime}/SPEC.md`。
//! 领域逻辑全部来自 `mien_core`：CRUD/生命周期走 [`SqliteProfileRepository`]，
//! 启动走 [`StartProfile`] + [`RuntimeSupervisor`]，代理凭据只经
//! [`MasterKey`] + [`ProxyRepository::load_secret`] 读取。
//!
//! 本模块只承担传输层职责：DTO 形状、游标分页、幂等键、HTTP 状态映射与
//! `REQ-API-021` 的派生字段。`401 -> 403 -> 404 -> 409` 的顺序由认证中间件与
//! 各处理函数里「先授权、再查存在性」的固定次序保证。

pub mod container;
pub mod containment;
pub mod export_import;
pub mod idempotency;
pub mod payload;
pub mod routes;
mod runtime_store;
pub mod view;
pub mod viewer;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use mien_core::CoreError;
use mien_core::domain::profile::{
    CopyOptions, CreateProfile, Profile, ProfileId, ProfileMode, ProfilePatch, ProfileStatus,
};
use mien_core::error::ErrorCode;
use mien_core::fingerprint::spec::{
    FingerprintSpec, Network, Platform, Spoof, Webrtc, Window, generate_seed,
};
use mien_core::fingerprint::{CapabilityManifest, NormalizedLocale, validate_spec};
use mien_core::ports::proxy::{ProxyId, ProxyInput, ProxyRepository};
use mien_core::ports::repository::ProfileRepository;
use mien_core::proxy::api::GrpcXrayApi;
use mien_core::proxy::attach::GatewayAttach;
use mien_core::proxy::engine::{
    EngineBinary, EngineController, EngineExit, EngineProcess, EngineState,
};
use mien_core::proxy::keys::{
    Credentials, MuxSettings, OutboundSpec, ProxyConfig, ProxyProtocol, TlsSettings, Transport,
    build_outbound,
};
use mien_core::runtime::{
    ProxyAttach, RestartPolicy, RuntimeSnapshot, RuntimeState, SandboxGate, StartProfile,
};
use mien_core::secrets::MasterKey;
use mien_core::storage::proxy::SqliteProxyRepository;
use mien_core::storage::sqlite::SqliteProfileRepository;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::RequestId;
use crate::auth::{AuditEvent, record_audit};
use crate::state::{AppState, XRAY_BIN_ENV};

/// 列表页大小上限（`docs/contracts/openapi.yaml#/components/parameters/Limit`）。
pub const MAX_LIMIT: u32 = 200;
/// 默认页大小。
pub const DEFAULT_LIMIT: u32 = 50;
/// 请求体上限；档案与复制输入远小于此值。
pub const MAX_BODY_BYTES: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// 错误信封
// ---------------------------------------------------------------------------

/// 传输层错误：稳定错误码 + HTTP 状态 + 可重试标记。
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub details: Option<Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retryable: false,
            details: None,
        }
    }

    /// `422 VALIDATION_FAILED`；`details.fields` 给出字段级原因。
    pub fn validation(field: &str, reason: impl Into<String>) -> Self {
        let mut error = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::ValidationFailed,
            "The request is not valid.",
        );
        error.details = Some(serde_json::json!({ "fields": { field: reason.into() } }));
        error
    }

    pub fn not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            ErrorCode::ProfileNotFound,
            "No such profile.",
        )
    }

    pub fn profile_deleted() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::ProfileDeleted,
            "The profile is soft-deleted; restore it first.",
        )
    }

    pub fn idempotency_conflict() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::IdempotencyConflict,
            "The Idempotency-Key was already used for a different request.",
        )
    }

    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::InternalUnexpected,
            "The server could not complete the request.",
        )
    }

    /// SQLx 读取错误；只暴露稳定错误码。
    pub fn storage(error: &sqlx::Error) -> Self {
        match error {
            sqlx::Error::Database(database)
                if matches!(database.code().as_deref(), Some("5") | Some("6")) =>
            {
                let mut error = Self::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    ErrorCode::StorageBusy,
                    "The database is busy; retry the request.",
                );
                error.retryable = true;
                error
            }
            _ => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::InternalUnexpected,
                "The server could not read its storage.",
            ),
        }
    }

    /// 领域错误到 HTTP 的稳定映射（`docs/ERROR-CODES.md`）。
    pub fn from_core(error: CoreError) -> Self {
        let code = error.code();
        let message = match &error {
            CoreError::Validation { message, .. } if !message.is_empty() => message.clone(),
            _ => core_message(code).to_owned(),
        };
        Self {
            status: status_for(code),
            code,
            message,
            retryable: retryable(code),
            details: None,
        }
    }

    pub fn into_response(self, request_id: &RequestId) -> Response {
        // `PROFILE_PURGE_FAILED` 契约要求顶层 `deletion_error`（PurgeFailure），
        // 不是嵌套在 `details` 里；其它错误码保持通用信封。
        if self.code == ErrorCode::ProfilePurgeFailed {
            if let Some(deletion_error) = self
                .details
                .as_ref()
                .and_then(|details| details.get("deletion_error"))
                .and_then(Value::as_str)
            {
                return response_with_deletion_error(
                    self.status,
                    self.code,
                    &self.message,
                    request_id,
                    true,
                    deletion_error,
                );
            }
        }
        crate::error_response_with(
            self.status,
            self.code,
            &self.message,
            request_id.as_str(),
            self.retryable,
            self.details,
        )
    }
}

/// `PROFILE_PURGE_FAILED` 的响应体：通用 Error 字段 + 顶层 `deletion_error`。
fn response_with_deletion_error(
    status: StatusCode,
    code: ErrorCode,
    message: &str,
    request_id: &RequestId,
    retryable: bool,
    deletion_error: &str,
) -> Response {
    let body = serde_json::json!({
        "code": code.as_str(),
        "message": message,
        "request_id": request_id.as_str(),
        "requestId": request_id.as_str(),
        "retryable": retryable,
        "deletion_error": deletion_error,
    });
    let mut response = (status, Json(body)).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(request_id.as_str()) {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(crate::REQUEST_ID_HEADER),
            value,
        );
    }
    response
}

fn status_for(code: ErrorCode) -> StatusCode {
    match code {
        ErrorCode::ProfileNotFound
        | ErrorCode::ProxyNotFound
        | ErrorCode::GroupNotFound
        | ErrorCode::TagNotFound
        | ErrorCode::RuntimeNotFound
        | ErrorCode::TokenNotFound
        | ErrorCode::KernelVersionNotFound
        | ErrorCode::ProxyEngineVersionNotFound
        | ErrorCode::ViewerNotAvailable => StatusCode::NOT_FOUND,
        ErrorCode::ProfileDeleted
        | ErrorCode::ProfileNotDeleted
        | ErrorCode::ProfileArchived
        | ErrorCode::RuntimeConflict
        | ErrorCode::IdempotencyConflict
        | ErrorCode::ResourceInUse
        | ErrorCode::GroupNameConflict
        | ErrorCode::TagNameConflict
        | ErrorCode::ProfileImportConflict
        | ErrorCode::ProfileRestoreUnavailable
        | ErrorCode::ProxyInboundConflict => StatusCode::CONFLICT,
        ErrorCode::DirectEgressDisabled
        | ErrorCode::ForbiddenScope
        | ErrorCode::AuthCsrfInvalid
        | ErrorCode::AuthOriginInvalid => StatusCode::FORBIDDEN,
        ErrorCode::AuthRequired | ErrorCode::AuthInvalid | ErrorCode::EventTicketInvalid => {
            StatusCode::UNAUTHORIZED
        }
        ErrorCode::AuthRateLimited | ErrorCode::QuotaExceeded => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::ValidationFailed
        | ErrorCode::FingerprintInvalid
        | ErrorCode::ProxyConfigInvalid
        | ErrorCode::ShareLinkInvalid
        | ErrorCode::RuntimeModeUnsupported
        | ErrorCode::KernelUnsupported
        | ErrorCode::UnsupportedProtocol
        | ErrorCode::TuicNotSupported => StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::StorageBusy
        | ErrorCode::ProxyEngineNotReady
        | ErrorCode::ProxyEngineApiUnavailable
        | ErrorCode::ProxyEngineCrashed
        | ErrorCode::InsufficientResources
        | ErrorCode::DisplayUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn retryable(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::StorageBusy
            | ErrorCode::ProfilePurgeFailed
            | ErrorCode::ProfileImportCleanupFailed
            | ErrorCode::RuntimeCdpTimeout
            | ErrorCode::RuntimeStopFailed
            | ErrorCode::ProxyEngineNotReady
            | ErrorCode::ProxyEngineApiUnavailable
            | ErrorCode::ProxyEngineCrashed
            | ErrorCode::ProxyInboundConflict
            | ErrorCode::InsufficientResources
            | ErrorCode::DisplayUnavailable
            | ErrorCode::QuotaExceeded
    )
}

/// 错误码的稳定人读消息；不含路径、凭据或驱动文本。
fn core_message(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::ProfileDeleted => "The profile is soft-deleted; restore it first.",
        ErrorCode::ProfileNotDeleted => "Only a soft-deleted profile can be purged.",
        ErrorCode::ProfileArchived => "The profile is archived; restore it first.",
        ErrorCode::ProfilePurgeFailed => "The profile directory could not be moved or removed.",
        ErrorCode::ProfileRestoreUnavailable => "The profile directory cannot be restored.",
        ErrorCode::ProfileImportConflict => "An imported profile already exists.",
        ErrorCode::ProfileImportCleanupFailed => {
            "The import was rolled back but its directories could not be removed; retry the request."
        }
        ErrorCode::RuntimeConflict => "A runtime is already active for this profile.",
        ErrorCode::ProxyEngineNotReady => "The shared proxy engine is not ready.",
        ErrorCode::ProxyEngineStartFailed => "The shared proxy engine could not start.",
        ErrorCode::KernelNotFound => "The kernel executable is missing.",
        ErrorCode::KernelChecksumMismatch => {
            "The kernel executable digest does not match the install record."
        }
        ErrorCode::StorageBusy => "The database is busy; retry the request.",
        ErrorCode::StorageIntegrityFailed => "Stored data failed its integrity check.",
        ErrorCode::SandboxUnavailable => "The browser sandbox could not be confirmed.",
        ErrorCode::RuntimeSpawnFailed => "The kernel process could not be started.",
        ErrorCode::RuntimeCdpTimeout => "The kernel did not expose CDP in time.",
        ErrorCode::RuntimeStopFailed => "The kernel process group did not stop in time.",
        ErrorCode::DirectEgressDisabled => "Direct egress is disabled on this server.",
        ErrorCode::ValidationFailed => "The request is not valid.",
        _ => "The server could not complete the request.",
    }
}

// ---------------------------------------------------------------------------
// 输入 DTO
// ---------------------------------------------------------------------------

/// `ProfileInput`（`docs/contracts/openapi.yaml#/components/schemas/ProfileInput`）。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileInput {
    pub name: String,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    pub fingerprint: FingerprintInput,
    #[serde(default)]
    pub proxy_id: Option<String>,
    pub mode: ProfileMode,
    #[serde(default)]
    pub automation_api: bool,
    #[serde(default)]
    pub start_url: Option<String>,
    #[serde(default)]
    pub kernel_version: Option<String>,
}

/// `ProfilePatch`；未给出的字段不变，显式 `null` 清空可空字段。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilePatchInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub group_id: Option<Option<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub notes: Option<Option<String>>,
    #[serde(default)]
    pub fingerprint: Option<FingerprintInput>,
    #[serde(default, deserialize_with = "double_option")]
    pub proxy_id: Option<Option<String>>,
    #[serde(default)]
    pub mode: Option<ProfileMode>,
    #[serde(default)]
    pub automation_api: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    pub start_url: Option<Option<String>>,
    /// 高级确认：允许把 `webrtc.disable_non_proxied_udp` 设为 `false`。
    /// 缺省或为 `false` 时该降级被拒绝（PRD-FR-020 / FP-012）。
    #[serde(default)]
    pub acknowledge_non_proxied_udp_disable: Option<bool>,
}

/// 保留「字段缺省」与「显式 null」的差别；`ProfilePatch` 需要清空可空列。
fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// 指纹输入（`docs/contracts/fingerprint-input.schema.json`）：不含 seed。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FingerprintInput {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub platform: Platform,
    pub platform_version: String,
    pub brand: String,
    pub brand_version: String,
    pub hardware_concurrency: u32,
    pub languages: Vec<String>,
    pub timezone: String,
    pub window: Window,
    #[serde(default)]
    pub spoof: Option<Spoof>,
    pub webrtc: Webrtc,
    pub network: Network,
}

const fn default_schema_version() -> u32 {
    mien_core::fingerprint::spec::SCHEMA_VERSION
}

impl FingerprintInput {
    /// 构造持久化规格；`seed_override` 用于 PATCH 保留已存 seed。
    ///
    /// # Errors
    /// seed 生成失败或规格不在内核能力清单内。
    pub fn into_spec(self, seed_override: Option<u32>) -> Result<FingerprintSpec, CoreError> {
        let spec = FingerprintSpec {
            schema_version: self.schema_version,
            seed: seed_override.unwrap_or(generate_seed()?),
            platform: self.platform,
            platform_version: self.platform_version,
            brand: self.brand,
            brand_version: self.brand_version,
            hardware_concurrency: self.hardware_concurrency,
            languages: self.languages,
            timezone: self.timezone,
            window: self.window,
            spoof: self.spoof,
            webrtc: self.webrtc,
            network: self.network,
        };
        let validated = validate_spec(&spec)?;
        Ok(with_normalized_locale(spec, validated.locale))
    }

    /// 构造规格，并把 `disable_non_proxied_udp=false` 交给高级确认判定。
    ///
    /// 返回降级信号时，调用方必须为它写 `proxy.non_proxied_udp.disable` 审计。
    ///
    /// # Errors
    /// seed 生成失败、规格不在清单内，或降级未获确认。
    pub fn into_spec_acknowledged(
        self,
        seed_override: Option<u32>,
        acknowledged: bool,
    ) -> Result<
        (
            FingerprintSpec,
            Option<mien_core::fingerprint::NetworkDowngrade>,
        ),
        CoreError,
    > {
        let spec = FingerprintSpec {
            schema_version: self.schema_version,
            seed: seed_override.unwrap_or(generate_seed()?),
            platform: self.platform,
            platform_version: self.platform_version,
            brand: self.brand,
            brand_version: self.brand_version,
            hardware_concurrency: self.hardware_concurrency,
            languages: self.languages,
            timezone: self.timezone,
            window: self.window,
            spoof: self.spoof,
            webrtc: self.webrtc,
            network: self.network,
        };
        let manifest = mien_core::fingerprint::CapabilityManifest::pinned()?;
        let validated =
            mien_core::fingerprint::validate_spec_acknowledged(&spec, &manifest, acknowledged)?;
        let explicit = with_normalized_locale(validated.explicit, validated.locale);
        Ok((explicit, validated.acknowledged_downgrade))
    }
}

/// 校验通过后写入规范化后的语言与时区；其余字段保持用户值。
fn with_normalized_locale(mut spec: FingerprintSpec, locale: NormalizedLocale) -> FingerprintSpec {
    spec.languages = locale.languages;
    spec.timezone = locale.timezone;
    spec
}

/// `POST /api/v1/profiles/{id}/duplicate` 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateInput {
    #[serde(default)]
    pub copy_fingerprint: bool,
    #[serde(default = "default_copy_proxy")]
    pub copy_proxy: bool,
}

const fn default_copy_proxy() -> bool {
    true
}

/// `POST /api/v1/profiles/{id}/migrate-kernel` 请求体。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MigrateKernelInput {
    pub kernel_version: String,
}

/// 迁移响应：前后版本都要回给调用方，审计与 UI 都依赖它。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MigrateKernelView {
    pub from_version: String,
    pub to_version: String,
}

// ---------------------------------------------------------------------------
// 列表查询与游标
// ---------------------------------------------------------------------------

/// 排序字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Name,
    UpdatedAt,
    CreatedAt,
    Status,
}

impl SortField {
    const fn as_sql(self) -> &'static str {
        match self {
            Self::Name => "p.name",
            Self::UpdatedAt => "p.updated_at",
            Self::CreatedAt => "p.created_at",
            Self::Status => "p.status",
        }
    }
}

/// 排序方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
}

/// 已校验的列表查询。
#[derive(Debug, Clone)]
pub struct ListQuery {
    pub limit: u32,
    pub q: Option<String>,
    pub group_id: Option<String>,
    pub tag: Option<String>,
    pub state: Option<RuntimeState>,
    pub status: Option<ProfileStatus>,
    pub sort: SortField,
    pub order: SortOrder,
    pub cursor: Option<crate::query::Cursor>,
}

/// 解析查询串；未知参数与非法枚举一律 422（`REQ-API-009`）。
///
/// # Errors
/// 未知筛选字段、非法枚举或超出上限的 `limit`。
pub fn parse_list_query(params: &BTreeMap<String, String>) -> Result<ListQuery, ApiError> {
    let mut unknown: Vec<&String> = params
        .keys()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "limit"
                    | "cursor"
                    | "q"
                    | "group_id"
                    | "tag"
                    | "state"
                    | "status"
                    | "sort"
                    | "order"
            )
        })
        .collect();
    unknown.sort();
    if let Some(field) = unknown.first() {
        return Err(ApiError::validation(
            field,
            "is not a supported filter for profile listing",
        ));
    }

    let limit = match params.get("limit") {
        Some(raw) => raw
            .parse::<u32>()
            .map_err(|_| ApiError::validation("limit", "must be an integer between 1 and 200"))?,
        None => DEFAULT_LIMIT,
    };
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ApiError::validation(
            "limit",
            "must be an integer between 1 and 200",
        ));
    }

    let q = match params.get("q") {
        Some(value) if value.chars().count() > 200 => {
            return Err(ApiError::validation("q", "must be at most 200 characters"));
        }
        Some(value) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    let group_id = params.get("group_id").cloned().filter(|v| !v.is_empty());
    if let Some(group_id) = &group_id {
        validate_ulid(group_id, "group_id")?;
    }
    let tag = params.get("tag").cloned().filter(|v| !v.is_empty());
    if let Some(tag) = &tag {
        if tag.chars().count() > 64 {
            return Err(ApiError::validation("tag", "must be at most 64 characters"));
        }
    }

    let state = match params.get("state") {
        Some(raw) => Some(parse_runtime_state(raw)?),
        None => None,
    };
    let status = match params.get("status") {
        Some(raw) => Some(parse_profile_status(raw)?),
        None => Some(ProfileStatus::Active),
    };
    let sort = match params.get("sort").map(String::as_str) {
        None => SortField::UpdatedAt,
        Some("name") => SortField::Name,
        Some("updated_at") => SortField::UpdatedAt,
        Some("created_at") => SortField::CreatedAt,
        Some("status") => SortField::Status,
        Some(_) => {
            return Err(ApiError::validation(
                "sort",
                "must be one of name, updated_at, created_at, status",
            ));
        }
    };
    let order = match params.get("order").map(String::as_str) {
        None => SortOrder::Desc,
        Some("asc") => SortOrder::Asc,
        Some("desc") => SortOrder::Desc,
        Some(_) => return Err(ApiError::validation("order", "must be asc or desc")),
    };
    let cursor = match params.get("cursor") {
        Some(raw) => Some(decode_cursor(raw)?),
        None => None,
    };

    Ok(ListQuery {
        limit,
        q,
        group_id,
        tag,
        state,
        status,
        sort,
        order,
        cursor,
    })
}

fn validate_ulid(value: &str, field: &str) -> Result<(), ApiError> {
    if ProfileId::from_string(value).is_valid() {
        Ok(())
    } else {
        Err(ApiError::validation(field, "must be a valid ULID"))
    }
}

fn parse_runtime_state(value: &str) -> Result<RuntimeState, ApiError> {
    match value {
        "starting" => Ok(RuntimeState::Starting),
        "running" => Ok(RuntimeState::Running),
        "stopping" => Ok(RuntimeState::Stopping),
        "stopped" => Ok(RuntimeState::Stopped),
        "crashed" => Ok(RuntimeState::Crashed),
        "failed" => Ok(RuntimeState::Failed),
        _ => Err(ApiError::validation(
            "state",
            "must be one of starting, running, stopping, stopped, crashed, failed",
        )),
    }
}

fn parse_profile_status(value: &str) -> Result<ProfileStatus, ApiError> {
    match value {
        "active" => Ok(ProfileStatus::Active),
        "archived" => Ok(ProfileStatus::Archived),
        "deleted" => Ok(ProfileStatus::Deleted),
        _ => Err(ApiError::validation(
            "status",
            "must be one of active, archived, deleted",
        )),
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks_exact(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

/// 分页游标委托给 `crate::query`，与审计/代理列表共用同一份编解码。
///
/// 这里曾复制过一份；两份一旦在上限或分隔符上漂移，同一个游标在不同端点
/// 就会表现不一致，因此只保留一处实现。
fn encode_cursor(key: &str, id: &str) -> String {
    crate::query::encode_cursor(key, id)
}

fn decode_cursor(text: &str) -> Result<crate::query::Cursor, ApiError> {
    crate::query::decode_cursor(text, |id| validate_ulid(id, "cursor").is_ok())
}

// ---------------------------------------------------------------------------
// 档案用例
// ---------------------------------------------------------------------------

/// 创建档案。
///
/// # Errors
/// 字段校验失败、代理/分组/标签不存在或存储繁忙。
pub async fn create(state: &AppState, input: ProfileInput) -> Result<view::ProfileView, ApiError> {
    let repository = repository(state)?;
    let pool = pool_for(state)?;
    let manifest = manifest()?;
    validate_name(&input.name)?;
    validate_notes(input.notes.as_deref())?;
    validate_start_url(input.start_url.as_deref())?;
    validate_tags(&input.tags)?;
    if let Some(group_id) = &input.group_id {
        ensure_group(pool, group_id).await?;
    }
    ensure_tags_exist(pool, &input.tags).await?;
    if let Some(proxy_id) = &input.proxy_id {
        ensure_proxy(pool, proxy_id).await?;
    }
    let kernel_version = match &input.kernel_version {
        Some(version) => {
            if !valid_kernel_version(version) {
                return Err(ApiError::validation(
                    "kernel_version",
                    "must be a four-part dotted version such as 148.0.7778.215",
                ));
            }
            version.clone()
        }
        None => manifest.kernel_version.clone(),
    };
    let fingerprint = input
        .fingerprint
        .into_spec(None)
        .map_err(ApiError::from_core)?;
    let profile = repository
        .create(CreateProfile {
            name: input.name,
            fingerprint,
            start_url: input.start_url,
            proxy_id: input.proxy_id,
            notes: input.notes,
            kernel_version,
            mode: input.mode,
            automation_api: input.automation_api,
        })
        .await
        .map_err(ApiError::from_core)?;
    if let Err(error) =
        write_relations(pool, &profile.id.0, input.group_id.as_deref(), &input.tags).await
    {
        // 关系写入失败时不留半成品档案；目录与行一起回收。
        let _ = repository.soft_delete(&profile.id).await;
        let _ = repository.purge(&profile.id).await;
        return Err(error);
    }
    let profile = repository
        .get(&profile.id)
        .await
        .map_err(ApiError::from_core)?;
    view::profile_view(
        pool,
        profile,
        None,
        deployment_limitations(&manifest.limitations, shared_display()),
    )
    .await
}

/// 读取单个档案。
///
/// # Errors
/// 档案不存在或存储错误。
pub async fn get(state: &AppState, id: &str) -> Result<view::ProfileView, ApiError> {
    let profile = load_profile(state, id).await?;
    let live = state.supervisor().state(&view::runtime_id(&profile.id));
    view::profile_view(
        pool_for(state)?,
        profile,
        live,
        deployment_limitations(&manifest()?.limitations, shared_display()),
    )
    .await
}

/// 分页列表（`REQ-API-009`）。
///
/// 排序键后固定用 `id` 作为决胜键，因此游标翻页无重复、无遗漏。
///
/// # Errors
/// 查询参数非法、游标非法或存储错误。
pub async fn list(state: &AppState, query: ListQuery) -> Result<view::ProfilePage, ApiError> {
    let repository = repository(state)?;
    let pool = pool_for(state)?;
    let rows = list_ids(pool, &query).await?;
    let has_more = rows.len() > query.limit as usize;
    let rows: Vec<(String, String)> = rows.into_iter().take(query.limit as usize).collect();
    let next_cursor = if has_more {
        rows.last().map(|(id, key)| encode_cursor(key, id))
    } else {
        None
    };
    let limitations = deployment_limitations(&manifest()?.limitations, shared_display());
    // 整页只取一次：逐条 `get` + `profile_view` 会让 50 行的首屏发 250 次查询。
    let ids: Vec<ProfileId> = rows
        .into_iter()
        .map(|(id, _)| ProfileId::from_string(id))
        .collect();
    let profiles = repository
        .get_many(&ids)
        .await
        .map_err(ApiError::from_core)?;
    let items = view::profile_views(pool, profiles, limitations).await?;
    Ok(view::ProfilePage { items, next_cursor })
}

async fn list_ids(pool: &SqlitePool, query: &ListQuery) -> Result<Vec<(String, String)>, ApiError> {
    let comparison = match query.order {
        SortOrder::Asc => ">",
        SortOrder::Desc => "<",
    };
    let direction = match query.order {
        SortOrder::Asc => "ASC",
        SortOrder::Desc => "DESC",
    };
    let sort = query.sort.as_sql();
    let state_filter = query.state.map(runtime_state_str);
    let status_filter = query.status.map(profile_status_str);
    let cursor_key = query.cursor.as_ref().map(|cursor| cursor.key.clone());
    let cursor_id = query.cursor.as_ref().map(|cursor| cursor.id.clone());

    let sql = format!(
        "SELECT p.id AS id, {sort} AS sort_key \
         FROM profiles p \
         LEFT JOIN runtimes r ON r.profile_id = p.id \
         WHERE (?1 IS NULL OR instr(p.name, ?1) > 0) \
           AND (?2 IS NULL OR p.group_id = ?2) \
           AND (?3 IS NULL OR EXISTS (SELECT 1 FROM profile_tags pt JOIN tags t ON t.id = pt.tag_id \
                                       WHERE pt.profile_id = p.id AND t.name = ?3)) \
           AND (?4 IS NULL OR COALESCE(r.state, 'stopped') = ?4) \
           AND (?5 IS NULL OR p.status = ?5) \
           AND (?6 IS NULL OR ({sort}, p.id) {comparison} (?6, ?7)) \
         ORDER BY {sort} {direction}, p.id {direction} \
         LIMIT ?8"
    );
    let rows = sqlx::query(&sql)
        .bind(query.q.clone())
        .bind(query.group_id.clone())
        .bind(query.tag.clone())
        .bind(state_filter)
        .bind(status_filter)
        .bind(cursor_key)
        .bind(cursor_id)
        .bind(i64::from(query.limit) + 1)
        .fetch_all(pool)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("id")
                    .map_err(|error| ApiError::storage(&error))?,
                row.try_get::<String, _>("sort_key")
                    .map_err(|error| ApiError::storage(&error))?,
            ))
        })
        .collect()
}

/// 更新档案。
///
/// # Errors
/// 档案不存在、已软删除、字段非法或存储错误。
pub async fn update(
    state: &AppState,
    id: &str,
    patch: ProfilePatchInput,
) -> Result<
    (
        view::ProfileView,
        Option<mien_core::fingerprint::NetworkDowngrade>,
    ),
    ApiError,
> {
    let repository = repository(state)?;
    let pool = pool_for(state)?;
    let current = load_profile(state, id).await?;
    if current.status == ProfileStatus::Deleted {
        return Err(ApiError::profile_deleted());
    }
    if let Some(name) = &patch.name {
        validate_name(name)?;
    }
    if let Some(notes) = patch.notes.as_ref().and_then(Option::as_deref) {
        validate_notes(Some(notes))?;
    }
    if let Some(start_url) = patch.start_url.as_ref().and_then(Option::as_deref) {
        validate_start_url(Some(start_url))?;
    }
    if let Some(tags) = &patch.tags {
        validate_tags(tags)?;
        ensure_tags_exist(pool, tags).await?;
    }
    if let Some(Some(group_id)) = &patch.group_id {
        ensure_group(pool, group_id).await?;
    }
    if let Some(Some(proxy_id)) = &patch.proxy_id {
        ensure_proxy(pool, proxy_id).await?;
    }
    // 指纹验证与降级判定一次完成：缺确认的 `disable_non_proxied_udp=false`
    // 在这里就被拒绝，不会走到下面的写入。
    let mut downgrade = None;
    if let Some(fingerprint) = &patch.fingerprint {
        let (_, acknowledged) = fingerprint
            .clone()
            .into_spec_acknowledged(
                Some(current.fingerprint.seed),
                patch.acknowledge_non_proxied_udp_disable.unwrap_or(false),
            )
            .map_err(ApiError::from_core)?;
        downgrade = acknowledged;
    }

    // 显式 `null` 先清空可空列；核心 PATCH 的 COALESCE 会保留其余列。
    let mut clear: Vec<&str> = Vec::new();
    if matches!(patch.notes, Some(None)) {
        clear.push("notes=NULL");
    }
    if matches!(patch.start_url, Some(None)) {
        clear.push("start_url=NULL");
    }
    if !clear.is_empty() {
        let statement = format!(
            "UPDATE profiles SET {}, updated_at=?1 WHERE id=?2",
            clear.join(",")
        );
        sqlx::query(&statement)
            .bind(mien_server_timestamp())
            .bind(&current.id.0)
            .execute(pool)
            .await
            .map_err(|error| ApiError::storage(&error))?;
    }

    // 写入路径同样走带确认的版本：`into_spec` 会重新校验并拒绝降级，绕过它
    // 等于让前面那次判定白做。
    let fingerprint = match patch.fingerprint {
        Some(input) => {
            let (spec, _) = input
                .into_spec_acknowledged(
                    Some(current.fingerprint.seed),
                    patch.acknowledge_non_proxied_udp_disable.unwrap_or(false),
                )
                .map_err(ApiError::from_core)?;
            Some(spec)
        }
        None => None,
    };
    repository
        .update(
            &current.id,
            ProfilePatch {
                name: patch.name,
                notes: patch.notes.flatten(),
                fingerprint,
                start_url: patch.start_url.flatten(),
                kernel_version: None,
                mode: patch.mode,
                automation_api: patch.automation_api,
            },
        )
        .await
        .map_err(ApiError::from_core)?;

    if let Some(proxy_id) = &patch.proxy_id {
        sqlx::query("UPDATE profiles SET proxy_id=?1, updated_at=?2 WHERE id=?3")
            .bind(proxy_id.clone())
            .bind(mien_server_timestamp())
            .bind(&current.id.0)
            .execute(pool)
            .await
            .map_err(|error| ApiError::storage(&error))?;
    }
    if patch.group_id.is_some() || patch.tags.is_some() {
        let group = match &patch.group_id {
            Some(value) => value.clone(),
            None => view::group_id(pool, &current.id.0).await?,
        };
        let tags = match &patch.tags {
            Some(tags) => tags.clone(),
            None => view::tags(pool, &current.id.0).await?,
        };
        write_relations(pool, &current.id.0, group.as_deref(), &tags).await?;
    }

    let profile = repository
        .get(&current.id)
        .await
        .map_err(ApiError::from_core)?;
    let live = state.supervisor().state(&view::runtime_id(&profile.id));
    let view = view::profile_view(
        pool,
        profile,
        live,
        deployment_limitations(&manifest()?.limitations, shared_display()),
    )
    .await?;
    Ok((view, downgrade))
}

/// 归档：`active -> archived`。
///
/// # Errors
/// 档案不存在、已删除/已归档、运行时非终态或存储错误。
pub async fn archive(state: &AppState, id: &str) -> Result<(), ApiError> {
    let repository = repository(state)?;
    let current = load_profile(state, id).await?;
    match current.status {
        ProfileStatus::Deleted => return Err(ApiError::profile_deleted()),
        ProfileStatus::Archived => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::ProfileArchived,
                "The profile is already archived.",
            ));
        }
        ProfileStatus::Active => {}
    }
    ensure_stopped(state, &current).await?;
    repository
        .archive(&current.id)
        .await
        .map_err(ApiError::from_core)?;
    Ok(())
}

/// 恢复：`archived|deleted -> active`。
///
/// 返回是否真的发生了状态转移：仓库层对已 `active` 的档案返回当时行而不写库，
/// 调用方据此避免为重放记一条 `profile.restored`。
///
/// # Errors
/// 档案不存在、回收站目录缺失（409）或存储错误。
pub async fn restore(state: &AppState, id: &str) -> Result<bool, ApiError> {
    let repository = repository(state)?;
    let current = load_profile(state, id).await?;
    let changed = current.status != ProfileStatus::Active;
    repository
        .restore(&current.id)
        .await
        .map(|_| changed)
        .map_err(ApiError::from_core)
}

/// 删除：默认软删除，`permanent=true` 永久清理。
///
/// 返回是否真的改变了状态：已软删除的档案再软删除是仓库层的幂等空操作，
/// 调用方据此避免重放 `profile.deleted`；永久清理成功必然删掉了一行。
///
/// # Errors
/// 档案不存在、运行时非终态（409）、状态不符或目录操作失败。
pub async fn delete(state: &AppState, id: &str, permanent: bool) -> Result<bool, ApiError> {
    let repository = repository(state)?;
    let pool = pool_for(state)?;
    let current = load_profile(state, id).await?;
    ensure_stopped(state, &current).await?;
    let repeated = !permanent && current.status == ProfileStatus::Deleted;
    let result = if permanent {
        repository.purge(&current.id).await
    } else {
        repository.soft_delete(&current.id).await.map(|_| ())
    };
    match result {
        Ok(()) => Ok(!repeated),
        Err(error) => Err(purge_error(pool, &current.id.0, error).await),
    }
}

/// `PROFILE_PURGE_FAILED` 携带行上写入的 `deletion_error`（PurgeFailure 契约）。
///
/// 其余错误保持通用信封；行读取失败时退化为 `unknown`，仍可重试。
async fn purge_error(pool: &SqlitePool, profile_id: &str, error: CoreError) -> ApiError {
    let mut mapped = ApiError::from_core(error);
    if mapped.code == ErrorCode::ProfilePurgeFailed {
        let deletion_error = sqlx::query_scalar::<_, Option<String>>(
            "SELECT deletion_error FROM profiles WHERE id=?1",
        )
        .bind(profile_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_else(|| "unknown".to_owned());
        mapped.details = Some(serde_json::json!({ "deletion_error": deletion_error }));
    }
    mapped
}

/// 复制档案（`REQ-PROFILE-004`）：新标识、新种子、新数据目录。
///
/// `copy_proxy=true` 时以源代理为模板新建 `proxies` 行，凭据用新 `proxy_id`
/// 作为 AAD 重新加密，不复用源行。
///
/// # Errors
/// 档案不存在/已删除、代理需要可用主密钥与凭据、存储错误。
pub async fn duplicate(
    state: &AppState,
    id: &str,
    input: DuplicateInput,
) -> Result<view::ProfileView, ApiError> {
    let repository = repository(state)?;
    let pool = pool_for(state)?;
    let source = load_profile(state, id).await?;
    if source.status == ProfileStatus::Deleted {
        return Err(ApiError::profile_deleted());
    }
    let source_proxy = source.proxy_id.clone().filter(|_| input.copy_proxy);
    let copy = repository
        .copy(
            &source.id,
            CopyOptions {
                copy_fingerprint: input.copy_fingerprint,
                copy_proxy: false,
            },
        )
        .await
        .map_err(ApiError::from_core)?;
    let copy_id = copy.id.clone();
    if let Some(proxy_id) = source_proxy {
        match clone_proxy(state, &proxy_id).await {
            Ok(new_proxy) => {
                if let Err(error) =
                    sqlx::query("UPDATE profiles SET proxy_id=?1, updated_at=?2 WHERE id=?3")
                        .bind(new_proxy.0)
                        .bind(mien_server_timestamp())
                        .bind(&copy_id.0)
                        .execute(pool)
                        .await
                {
                    return Err(ApiError::storage(&error));
                }
            }
            Err(error) => {
                // 复制失败不留半成品档案：目录与行一起回收。
                let _ = repository.soft_delete(&copy_id).await;
                let _ = repository.purge(&copy_id).await;
                return Err(error);
            }
        }
    }
    let profile = repository
        .get(&copy_id)
        .await
        .map_err(ApiError::from_core)?;
    view::profile_view(pool, profile, None, manifest()?.limitations.clone()).await
}

/// 新建一条代理行，内容取自源代理并重新加密。
async fn clone_proxy(state: &AppState, proxy_id: &str) -> Result<ProxyId, ApiError> {
    let pool = pool_for(state)?;
    let key = master_key(state)?;
    let key_bytes: [u8; 32] = key
        .as_bytes()
        .try_into()
        .map_err(|_| ApiError::internal())?;
    let repository = SqliteProxyRepository::new(pool.clone(), MasterKey::from_bytes(key_bytes));
    let source_id = ProxyId(proxy_id.to_owned());
    let view = repository
        .get(&source_id)
        .await
        .map_err(ApiError::from_core)?;
    let secret = repository
        .load_secret(&source_id)
        .await
        .map_err(|_error| proxy_not_ready())?;
    let created = repository
        .create(ProxyInput {
            name: view.name,
            kind: view.kind,
            server: view.server,
            port: view.port,
            options: secret.options.clone(),
            credentials: secret.credentials.clone(),
        })
        .await
        .map_err(ApiError::from_core)?;
    Ok(created.id)
}

// ---------------------------------------------------------------------------
// 内核迁移
// ---------------------------------------------------------------------------

/// 迁移结果：审计与响应都需要迁移前后的版本。
pub struct KernelMigration {
    pub from_version: String,
    pub to_version: String,
}

/// 把档案绑定到另一个内核版本（`RT-026`）。
///
/// 顺序是刻意的：先确认档案不在运行，再做全部 preflight，最后才写绑定。
/// 任何一步失败都保留原 `kernel_version` 与数据目录，不留半成品。
///
/// # Errors
/// 档案不存在/已删除/已归档、运行时非终态、目标版本非法、内核缺失、
/// 摘要不符或存储错误。
pub async fn migrate_kernel(
    state: &AppState,
    id: &str,
    target_version: &str,
) -> Result<KernelMigration, ApiError> {
    let repository = repository(state)?;
    let profile = load_profile(state, id).await?;
    match profile.status {
        ProfileStatus::Deleted => return Err(ApiError::profile_deleted()),
        ProfileStatus::Archived => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::ProfileArchived,
                "Archived profiles cannot migrate kernels.",
            ));
        }
        ProfileStatus::Active => {}
    }

    // 运行中的档案不能被改绑定：进程还在用旧内核，改行只会让两边对不上。
    let runtime_id = view::runtime_id(&profile.id);
    if state.supervisor().state(&runtime_id).is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::RuntimeConflict,
            "Stop the runtime before migrating its kernel.",
        ));
    }

    if !valid_kernel_version(target_version) {
        return Err(ApiError::validation(
            "kernel_version",
            "must be four dot-separated numeric components",
        ));
    }
    if target_version == profile.kernel_version {
        // 幂等：目标与当前一致时不写审计，也不假装发生过迁移。
        return Ok(KernelMigration {
            from_version: profile.kernel_version.clone(),
            to_version: profile.kernel_version.clone(),
        });
    }

    preflight_kernel(state, target_version)?;

    repository
        .update(
            &profile.id,
            ProfilePatch {
                kernel_version: Some(target_version.to_owned()),
                ..ProfilePatch::default()
            },
        )
        .await
        .map_err(ApiError::from_core)?;

    Ok(KernelMigration {
        from_version: profile.kernel_version,
        to_version: target_version.to_owned(),
    })
}

/// 目标内核的 preflight：文件存在；当目标版本就是清单钉住的那个版本时，
/// 摘要必须与清单一致。
///
/// 能力清单只描述它自己那一个版本（`kernel_version` + `sha256`），因此对别的
/// 版本只能确认文件存在，不能凭空断言摘要——那会把「未验证」谎报为「已验证」。
/// 不写任何绑定，因此可以反复调用。
fn preflight_kernel(state: &AppState, target_version: &str) -> Result<PathBuf, ApiError> {
    let manifest = manifest()?;
    let path = resolve_kernel_for_version(state, target_version)?;
    if target_version == manifest.kernel_version && !manifest.sha256.is_empty() {
        let sha256 =
            mien_core::kernel::registry::binary_sha256(&path).map_err(ApiError::from_core)?;
        if sha256 != manifest.sha256 {
            return Err(ApiError::from_core(CoreError::validation(
                ErrorCode::KernelChecksumMismatch,
                format!(
                    "kernel {target_version} digest {sha256} does not match the pinned manifest {}",
                    manifest.sha256
                ),
            )));
        }
    }
    Ok(path)
}

/// 按版本解析内核可执行文件；`MIEN_KERNEL_BIN` 只覆盖清单钉住的版本。
fn resolve_kernel_for_version(state: &AppState, version: &str) -> Result<PathBuf, ApiError> {
    let manifest = manifest()?;
    if version == manifest.kernel_version {
        if let Some(path) = state.kernel_bin() {
            return Ok(path.to_path_buf());
        }
    }
    ["Chromium.app/Contents/MacOS/Chromium", "Chromium", "chrome"]
        .into_iter()
        .map(|name| {
            state
                .data_root()
                .join("kernels")
                .join(version)
                .join(platform_triplet())
                .join(name)
        })
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            ApiError::from_core(CoreError::validation(
                ErrorCode::KernelVersionNotFound,
                format!("kernel {version} is not installed"),
            ))
        })
}

// ---------------------------------------------------------------------------
// 启动 / 停止 / 运行时
// ---------------------------------------------------------------------------

/// 启动档案：`REQ-API-021` 要求直连显式授权、代理缺失 fail-closed。
///
/// # Errors
/// 档案不存在、已删除/已归档、直连未授权、代理引擎未就绪、内核缺失或启动失败。
pub async fn start(state: &AppState, id: &str) -> Result<view::RuntimeView, ApiError> {
    let pool = pool_for(state)?;
    let profile = load_profile(state, id).await?;
    match profile.status {
        ProfileStatus::Deleted => return Err(ApiError::profile_deleted()),
        ProfileStatus::Archived => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::ProfileArchived,
                "Archived profiles cannot be started.",
            ));
        }
        ProfileStatus::Active => {}
    }
    let direct = profile.proxy_id.is_none();
    if direct && !state.allow_direct_egress() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::DirectEgressDisabled,
            "Direct egress is disabled on this server.",
        ));
    }

    let manifest = manifest()?;
    let (binary, binary_sha256) = resolve_kernel(state, &profile, manifest)?;
    let runtime_id = view::runtime_id(&profile.id);

    // 代理路径：真实主密钥 + 真实凭据；任何缺失都以 PROXY_ENGINE_NOT_READY 失败关闭。
    let mut attach: Option<Arc<GatewayAttach<GrpcXrayApi>>> = None;
    let mut engine: Option<Arc<SharedEngine>> = None;
    if let Some(proxy_id) = &profile.proxy_id {
        let (shared, spec) = proxy_readiness(state, proxy_id).await?;
        attach = Some(shared.attach(spec));
        engine = Some(shared);
    }
    let proxy: Option<&dyn ProxyAttach> = attach.as_deref().map(|value| value as &dyn ProxyAttach);

    // 共享引擎可能在本次启动前就因其他档案而存在；无论本次是否代理，包含性
    // 探针都要面对同一个管理 API。
    let management_api = {
        let slot = state.engine_slot().lock().await;
        slot.as_ref().map(|engine| engine.management_api())
    };

    let request = StartProfile {
        profile: &profile,
        binary,
        binary_sha256,
        manifest,
        data_root: state.data_root().to_path_buf(),
        sandbox_kind: manifest.sandbox_kind.clone(),
        // REQ-RUNTIME-014：服务端只有显式 `ALLOW_UNSANDBOXED=1` 且包含性探针
        // 通过时才有无沙箱例外；桌面端没有这个构造。
        // 直连档案也可能与一个正在运行的共享引擎共存；包含性探针按宿主实际
        // 状态拿到管理 API，而不是只按本次档案是否代理推断。
        sandbox: SandboxGate::server(state.allow_unsandboxed(), state.containment())
            .with_management_api(management_api),
        proxy,
        stop_timeout: Duration::from_secs(5),
        restart: RestartPolicy::none(),
        // REQ-FP-008：HTTP 契约没有跨系统确认输入，控制面不得替调用方确认。
        // 平台与宿主不一致的档案因此以 FINGERPRINT_INVALID 拒绝启动。
        persona_confirmed: false,
    };
    let result = request.start(state.supervisor(), &runtime_id).await;

    match result {
        Ok(started) => {
            let bindings = started.proxy.as_ref().map(|attachment| {
                runtime_store::ProxyBindings::from_attachment(
                    &started.snapshot.runtime_id,
                    attachment,
                )
            });
            persist_started(pool, &profile, &started.snapshot, bindings.as_ref()).await?;
            // 成功启动必然进入 `running`：同一事务把本次 isolation 复制为历史结论。
            // 本次启动的披露（降低保证、跨系统、IPv6 不失败关闭）必须随响应返回，
            // 否则客户端看不到 `REQ-FP-008`/`REQ-FP-017` 要求说明的限制。
            let mut limitations = started.disclosures.clone();
            limitations.extend(deployment_limitations(
                &manifest.limitations,
                shared_display(),
            ));
            match view::runtime_row(pool, &profile.id.0).await? {
                Some(row) => Ok(view::RuntimeView::from_row(
                    &row,
                    direct,
                    limitations.clone(),
                )),
                None => Ok(view::RuntimeView::from_snapshot(
                    &started.snapshot,
                    limitations,
                )),
            }
        }
        Err(error) => {
            // 监督器的终态是唯一事实来源：就绪前退出落 `crashed`，取消落
            // `stopped`，其余落 `failed`。
            let terminal = state.supervisor().state(&runtime_id);
            let _ =
                persist_start_failure(pool, &profile, error.code_str(), terminal.as_ref()).await;
            if let Some(engine) = engine {
                // 失败启动不得留下代理绑定。
                let _ = engine.detach(&runtime_id);
            }
            Err(ApiError::from_core(error))
        }
    }
}

/// 停止档案；没有运行时记录时幂等返回 `stopped`。
///
/// 清理顺序固定（REQ-RUNTIME-011）：确认进程组退出 → 快照四个 `proxy_*` 绑定 →
/// 按快照 tag 删除路由和入站 → 在同一事务里递减非终态引用并清空绑定 → 归零时
/// 删除 Xray 出站与 `proxy_outbounds` 行。进程组未确认退出时直接返回错误，绑定与
/// 引用保持原样，由下一次重试继续。
///
/// # Errors
/// 档案不存在、进程组无法终止或存储错误。
pub async fn stop(
    state: &AppState,
    id: &str,
    request_id: &str,
) -> Result<view::RuntimeView, ApiError> {
    let pool = pool_for(state)?;
    let profile = load_profile(state, id).await?;
    let runtime_id = view::runtime_id(&profile.id);
    let stopped = if state.supervisor().state(&runtime_id).is_some() {
        Some(
            state
                .supervisor()
                .stop_with_outcome(&runtime_id)
                .await
                .map_err(ApiError::from_core)?,
        )
    } else {
        None
    };
    let engine = state.engine_slot().lock().await.clone();

    // 第 2 步：在任何清空之前快照四个绑定。控制面重启后进程内绑定已不存在，
    // 持久化行是 tag 的唯一来源。
    let bindings = runtime_store::proxy_bindings(pool, &profile.id.0).await?;
    // 第 3 步：按快照 tag 删除路由与入站；两个调用都幂等，重复清理安全。
    if let Some(engine) = &engine {
        remove_engine_proxy_resources(engine, &bindings);
        if profile.proxy_id.is_some() {
            if let Err(error) = engine.detach(&runtime_id) {
                tracing::warn!(
                    runtime_id = %runtime_id,
                    code = error.code().as_str(),
                    "cannot release the in-memory proxy binding"
                );
            }
        }
    }

    let view = match &stopped {
        Some((snapshot, _)) => {
            // 第 4 步：递减与清空在同一事务里完成（见 `persist_stopped`）。
            persist_stopped(pool, &profile.id.0, snapshot).await?;
            match view::runtime_row(pool, &profile.id.0).await? {
                Some(row) => view::RuntimeView::from_row(
                    &row,
                    profile.proxy_id.is_none(),
                    deployment_limitations(&manifest()?.limitations, shared_display()),
                ),
                None => view::RuntimeView::from_snapshot(
                    snapshot,
                    deployment_limitations(&manifest()?.limitations, shared_display()),
                ),
            }
        }
        None => {
            persist_stopped_without_snapshot(pool, &profile.id.0).await?;
            match view::runtime_row(pool, &profile.id.0).await? {
                Some(row) => view::RuntimeView::from_row(
                    &row,
                    profile.proxy_id.is_none(),
                    deployment_limitations(&manifest()?.limitations, shared_display()),
                ),
                None => view::RuntimeView::never_started(&profile),
            }
        }
    };

    // 第 5 步：零引用孤儿清理。绑定已清空的运行时不再贡献 key，重试只会清理
    // 上一次删除失败留下的 `proxy_outbounds` 行，不会重复递减。
    sweep_zero_ref_outbounds(pool, engine.as_deref()).await;

    // 强制终止必须留审计：超时后的整组 `SIGKILL` 与用户主动停止不是一回事。
    if let Some((snapshot, outcome)) = &stopped {
        if outcome.forced {
            audit_forced_stop(state, &profile.id.0, request_id, snapshot).await;
        }
    }
    Ok(view)
}

/// 按快照 tag 删除运行时自己的路由与入站；不清空整张路由表。
fn remove_engine_proxy_resources(engine: &SharedEngine, bindings: &runtime_store::ProxyBindings) {
    let api = engine.api();
    if let Some(rule_tag) = &bindings.rule_tag {
        if let Err(error) = mien_core::proxy::api::remove_rule(&*api, rule_tag) {
            tracing::warn!(
                rule_tag = %rule_tag,
                code = error.code().as_str(),
                "cannot remove the runtime route rule"
            );
        }
    }
    if let Some(inbound_tag) = &bindings.inbound_tag {
        if let Err(error) = mien_core::proxy::api::remove_inbound(&*api, inbound_tag) {
            tracing::warn!(
                inbound_tag = %inbound_tag,
                code = error.code().as_str(),
                "cannot remove the runtime inbound"
            );
        }
    }
}

/// 清理零引用出站：先删 Xray 出站，成功后才删除数据库行。
///
/// 删除失败时保留零引用行作为孤儿标记，下一次停止或启动对账会重试；不会因为
/// 运行时绑定已清空而失去要清理的 key。
async fn sweep_zero_ref_outbounds(pool: &SqlitePool, engine: Option<&SharedEngine>) {
    // 没有共享引擎就无法确认 Xray 出站已删除；保留零引用行作为重试标记，
    // 而不是在数据库里假装资源已经消失。
    let Some(engine) = engine else {
        return;
    };
    let keys = match runtime_store::zero_ref_outbound_keys(pool).await {
        Ok(keys) => keys,
        Err(error) => {
            tracing::warn!(
                code = error.code.as_str(),
                "cannot list zero-reference outbounds"
            );
            return;
        }
    };
    for key in keys {
        if mien_core::proxy::api::remove_outbound(&*engine.api(), &key).is_err() {
            tracing::warn!(
                outbound_key = %key,
                "cannot remove the Xray outbound; keeping the zero-reference row for a retry"
            );
            continue;
        }
        if let Err(error) = runtime_store::delete_zero_ref_outbound(pool, &key).await {
            tracing::warn!(
                outbound_key = %key,
                code = error.code.as_str(),
                "cannot delete the zero-reference outbound row"
            );
        }
    }
}

/// 记录一次强制终止；事件类型沿用既有的 `runtime.stopped`。
async fn audit_forced_stop(
    state: &AppState,
    profile_id: &str,
    request_id: &str,
    snapshot: &RuntimeSnapshot,
) {
    audit(
        state,
        "runtime.stopped",
        &format!("profile:{profile_id}"),
        request_id,
        json!({
            "forced": true,
            "runtime_id": snapshot.runtime_id,
            "exit_code": snapshot.exit_code,
        }),
    )
    .await;
}

/// 当前运行时：优先进程内快照，其次持久化行，最后合成 `stopped`。
///
/// # Errors
/// 档案不存在或存储错误。
/// 部署级限制：共享 X11 显示（部署设置了 `DISPLAY` 时）与清单声明的已知问题。
///
/// 共享显示是部署配置而不是运行时属性：同一容器里的每个档案都画在同一块屏幕上，
/// 因此不作为运行时字段返回，改由 `limitations` 说明（`REQ-RUNTIME-007`）。
/// 部署是否提供共享 X11 显示。容器 entrypoint 会导出 `DISPLAY`；桌面宿主通常没有。
fn shared_display() -> bool {
    std::env::var_os("DISPLAY").is_some()
}

fn deployment_limitations(manifest_limitations: &[String], shared_display: bool) -> Vec<String> {
    let mut limitations = Vec::new();
    if shared_display {
        limitations.push(
            "This profile runs on the shared X11 display the deployment configured; every other profile in the same container draws on the same screen, so windows are not isolated."
                .to_owned(),
        );
    }
    limitations.extend(manifest_limitations.iter().cloned());
    limitations
}

pub async fn runtime(state: &AppState, id: &str) -> Result<view::RuntimeView, ApiError> {
    let pool = pool_for(state)?;
    let profile = load_profile(state, id).await?;
    let runtime_id = view::runtime_id(&profile.id);
    if let Some(snapshot) = state.supervisor().state(&runtime_id) {
        return Ok(view::RuntimeView::from_snapshot(
            &snapshot,
            deployment_limitations(&manifest()?.limitations, shared_display()),
        ));
    }
    match view::runtime_row(pool, &profile.id.0).await? {
        Some(row) => Ok(view::RuntimeView::from_row(
            &row,
            profile.proxy_id.is_none(),
            deployment_limitations(&manifest()?.limitations, shared_display()),
        )),
        None => Ok(view::RuntimeView::never_started(&profile)),
    }
}

/// `GET /api/v1/profiles/{id}/logs?limit=` 的响应体。
#[derive(Debug, Clone, Serialize)]
pub struct LogTail {
    pub lines: Vec<String>,
    /// 请求的上限；与 `lines.len()` 一起说明是否被截断。
    pub limit: usize,
    pub truncated: bool,
}

/// 日志尾部上限：与 `RuntimeLogs::tail` 的硬上限一致。
pub const MAX_LOG_LINES: usize = 1000;

/// 读取档案的有界、脱敏日志尾部（`RT-025`）。
///
/// 先看内存尾部（进程内仍有运行时），再退回磁盘轮转文件（服务端重启后）。
/// 两处都为空时返回 `RUNTIME_NOT_FOUND`：档案存在但从没启动过，也没有保留日志。
///
/// # Errors
/// 档案不存在/已删除、limit 越界或存储/IO 错误。
pub async fn logs(state: &AppState, id: &str, limit: Option<usize>) -> Result<LogTail, ApiError> {
    let limit = limit.unwrap_or(200);
    if !(1..=MAX_LOG_LINES).contains(&limit) {
        return Err(ApiError::validation(
            "limit",
            format!("must be between 1 and {MAX_LOG_LINES}"),
        ));
    }
    let profile = load_profile(state, id).await?;
    if profile.status == ProfileStatus::Deleted {
        return Err(ApiError::profile_deleted());
    }

    let runtime_id = view::runtime_id(&profile.id);
    // 进程内没有这条运行时就从磁盘读：服务端重启后内存尾部是空的。
    let mut lines = state
        .supervisor()
        .logs_tail(&runtime_id, limit)
        .unwrap_or_default();

    if lines.is_empty() {
        // 路径形状由仓储的 `RT-018` 约定固定；这里直接拼，避免把私有 trait
        // 方法暴露成公共 API。
        let dir = state
            .data_root()
            .join("profiles")
            .join(&profile.id.0)
            .join("logs");
        lines = mien_core::runtime::logs::RuntimeLogs::tail_from_dir(&dir, limit)
            .map_err(|_| ApiError::internal())?;
    }

    if lines.is_empty() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::RuntimeNotFound,
            "This profile has no runtime logs.",
        ));
    }
    let truncated = lines.len() >= limit;
    Ok(LogTail {
        lines,
        limit,
        truncated,
    })
}

// ---------------------------------------------------------------------------
// 共享代理引擎
// ---------------------------------------------------------------------------

/// 宿主共享的单个 Xray 引擎：所有代理档案共用同一进程与控制器。
///
/// 子进程由控制器持有（[`EngineController::install_engine`]）：`EngineProcess`
/// 在 drop 时终止子进程，控制器与这里同寿命，崩溃路径也能从控制器里取回它。
pub struct SharedEngine {
    controller: Arc<EngineController<GrpcXrayApi>>,
    api: Arc<GrpcXrayApi>,
    /// 引擎级 `ProxyAttach`：释放绑定、驱动恢复，不持有任何档案的凭据。
    recovery: Arc<GatewayAttach<GrpcXrayApi>>,
    binary: PathBuf,
    sha256: String,
}

impl SharedEngine {
    /// 共享引擎的控制器；检查资源接管与 `chk:*` 清理需要在同一把锁下调用。
    pub(crate) fn controller(&self) -> &Arc<EngineController<GrpcXrayApi>> {
        &self.controller
    }

    /// 为一个代理配置构造出站适配器；不复用其他档案的出站规格。
    pub fn attach(&self, spec: OutboundSpec) -> Arc<GatewayAttach<GrpcXrayApi>> {
        let attach = Arc::new(GatewayAttach::new(self.controller.clone(), spec));
        attach.register_engine(EngineBinary {
            path: self.binary.clone(),
            sha256: self.sha256.clone(),
        });
        attach
    }

    /// 释放一个运行时的入站与出站引用。
    ///
    /// # Errors
    /// 引用计数与绑定不一致时返回 `PROXY_OUTBOUND_REFCOUNT_MISMATCH`。
    pub fn detach(&self, runtime_id: &str) -> Result<(), CoreError> {
        self.controller.release(runtime_id).map(|_| ())
    }

    /// 共享引擎的管理 API 客户端；代理检查用它创建与回收 `chk:*` 临时资源。
    ///
    /// 复用同一进程与同一控制器：调用方不得借此再起第二个引擎。
    pub fn api(&self) -> Arc<GrpcXrayApi> {
        self.api.clone()
    }

    /// 管理 API 的回环地址；服务端包含性探针用它验证内核身份不可达。
    pub fn management_api(&self) -> std::net::SocketAddr {
        self.api.addr()
    }
}

/// 解析代理档案的共享引擎并返回本次启动的出站规格。
async fn proxy_readiness(
    state: &AppState,
    proxy_id: &str,
) -> Result<(Arc<SharedEngine>, OutboundSpec), ApiError> {
    let pool = pool_for(state)?;
    let key = master_key(state)?;
    let key_bytes: [u8; 32] = key
        .as_bytes()
        .try_into()
        .map_err(|_| ApiError::internal())?;
    let repository = SqliteProxyRepository::new(pool.clone(), MasterKey::from_bytes(key_bytes));
    let id = ProxyId(proxy_id.to_owned());
    let view = repository.get(&id).await.map_err(|error| {
        if error.code() == ErrorCode::ProxyNotFound {
            proxy_not_ready()
        } else {
            ApiError::from_core(error)
        }
    })?;
    let secret = repository
        .load_secret(&id)
        .await
        .map_err(|_error| proxy_not_ready())?;
    let config = ProxyConfig {
        protocol: protocol_for(view.kind),
        server: view.server,
        port: view.port,
        transport: Transport::Tcp,
        tls: TlsSettings::default(),
        mux: MuxSettings::default(),
        options: secret
            .options
            .iter()
            .filter_map(|(name, value)| value.as_str().map(|text| (name.clone(), text.to_owned())))
            .collect(),
        credentials: Credentials {
            values: secret.credentials.clone(),
        },
    };
    let spec = build_outbound(&config, key.as_bytes()).map_err(ApiError::from_core)?;
    let engine = ensure_engine(state).await?;
    Ok((engine, spec))
}

fn protocol_for(kind: mien_core::ports::proxy::ProxyKind) -> ProxyProtocol {
    use mien_core::ports::proxy::ProxyKind;
    match kind {
        ProxyKind::Vless => ProxyProtocol::Vless,
        ProxyKind::Vmess => ProxyProtocol::Vmess,
        ProxyKind::Shadowsocks => ProxyProtocol::Shadowsocks,
        ProxyKind::Trojan => ProxyProtocol::Trojan,
        ProxyKind::Hysteria2 => ProxyProtocol::Hysteria2,
        ProxyKind::Wireguard => ProxyProtocol::Wireguard,
        ProxyKind::Http => ProxyProtocol::Http,
        ProxyKind::Https => ProxyProtocol::Https,
        ProxyKind::Socks5 => ProxyProtocol::Socks5,
    }
}

/// 代理资源缺失统一映射为 `503 PROXY_ENGINE_NOT_READY`；绝不回落到直连或占位配置。
fn proxy_not_ready() -> ApiError {
    ApiError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: ErrorCode::ProxyEngineNotReady,
        message: core_message(ErrorCode::ProxyEngineNotReady).to_owned(),
        retryable: true,
        details: None,
    }
}

/// 首次代理启动时拉起共享引擎；此后复用同一进程与控制器。
pub(crate) async fn ensure_engine(state: &AppState) -> Result<Arc<SharedEngine>, ApiError> {
    let mut slot = state.engine_slot().lock().await;
    if let Some(engine) = slot.as_ref() {
        return Ok(engine.clone());
    }
    let binary = xray_binary(state);
    let sha256 =
        mien_core::kernel::registry::binary_sha256(&binary).map_err(|_| proxy_not_ready())?;
    let process = EngineProcess::start(&binary, &sha256)
        .await
        .map_err(|_| proxy_not_ready())?;
    let api = process.api();
    let controller = Arc::new(EngineController::with_fallback(Arc::clone(&api), false));
    controller.set_state(EngineState::Running);
    controller.register_binary(EngineBinary {
        path: binary.clone(),
        sha256: sha256.clone(),
    });
    // 控制器持有子进程：崩溃路径（`crash`）与重建都从这里取。
    controller.install_engine(process).await;
    let recovery = Arc::new(GatewayAttach::recovery(Arc::clone(&controller)));
    let shared = Arc::new(SharedEngine {
        controller,
        api,
        recovery: Arc::clone(&recovery),
        binary,
        sha256,
    });
    // 接管：上一个控制面崩溃时检查留下的 `chk:*` 资源只存在于引擎里。这里在
    // 引擎槽位锁内完成；检查路径必须等 `ensure_engine` 返回后才会创建新资源。
    if crate::proxies::take_over_check_resources(&shared)
        .await
        .is_err()
    {
        return Err(proxy_not_ready());
    }
    // 生产接线：一个轮询器盯住唯一的引擎子进程，退出即走有界重建。
    let exits = recovery.spawn_exit_watch();
    tokio::spawn(drain_engine_exits(
        Arc::downgrade(&shared),
        Arc::clone(state.supervisor()),
        state.db().cloned(),
        state.events().clone(),
        exits,
    ));
    *slot = Some(shared.clone());
    Ok(shared)
}

/// 共享引擎重建失败后停止内核的宽限，与 HTTP `start` 的 `stop_timeout` 一致。
const ENGINE_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// 排空共享引擎退出结果（REQ-PROXY-022）。
///
/// 重建成功只发布 `proxy.engine.rebuilt`：活内核保持 `running` 与原端口。窗口
/// 耗尽则把受影响的运行时逐个经 `stopping` 清理并写 `failed`，再发布
/// `proxy.engine.failed`。清理未能确认进程组退出时保留非终态行与端口租约。
async fn drain_engine_exits(
    engine: std::sync::Weak<SharedEngine>,
    supervisor: Arc<mien_core::runtime::RuntimeSupervisor>,
    pool: Option<SqlitePool>,
    events: crate::events::EventRuntime,
    mut exits: tokio::sync::mpsc::UnboundedReceiver<EngineExit>,
) {
    while let Some(outcome) = exits.recv().await {
        let Some(engine) = engine.upgrade() else {
            break;
        };
        match outcome {
            EngineExit::Rebuilt {
                pid,
                api_port,
                runtimes,
            } => {
                let payload = engine_event_payload("rebuilt", pid, api_port, &runtimes, None, None);
                publish_engine_event(&pool, &events, "proxy.engine.rebuilt", &payload).await;
            }
            EngineExit::Failed { api_port, runtimes } => {
                let mut affected = Vec::with_capacity(runtimes.len());
                for runtime_id in runtimes {
                    match supervisor
                        .engine_teardown(
                            &runtime_id,
                            Some(&*engine.recovery),
                            ENGINE_TEARDOWN_TIMEOUT,
                        )
                        .await
                    {
                        Ok(snapshot) => {
                            persist_engine_failure(&pool, &snapshot).await;
                            affected.push(snapshot.profile_id);
                        }
                        Err(error) => {
                            tracing::warn!(
                                runtime_id = %runtime_id,
                                code = error.code().as_str(),
                                "engine teardown could not confirm the kernel exit"
                            );
                            // 清理未完成：行保持 `stopping` 与端口租约，由下一次
                            // 启动对账继续（REQ-PROXY-022 / REQ-PROXY-023）。
                            if let Some(snapshot) = supervisor.state(&runtime_id) {
                                persist_engine_failure(&pool, &snapshot).await;
                                affected.push(snapshot.profile_id);
                            }
                        }
                    }
                }
                let payload = engine_event_payload(
                    "failed",
                    None,
                    api_port,
                    &affected,
                    Some(ErrorCode::ProxyEngineCrashed.as_str()),
                    Some("shared proxy engine rebuild window exhausted"),
                );
                publish_engine_event(&pool, &events, "proxy.engine.failed", &payload).await;
            }
        }
    }
}

/// 写入引擎失败后的运行时行；`failed` 是终态，`stopping` 保留端口租约。
async fn persist_engine_failure(pool: &Option<SqlitePool>, snapshot: &RuntimeSnapshot) {
    let Some(pool) = pool else {
        return;
    };
    if let Err(error) = persist_stopped(pool, &snapshot.profile_id, snapshot).await {
        tracing::warn!(
            profile_id = %snapshot.profile_id,
            code = error.code.as_str(),
            "cannot persist the runtime row after an engine failure"
        );
    }
}

/// `proxy.engine.failed`/`proxy.engine.rebuilt` 的契约 payload
///（`docs/contracts/events.schema.json#/$defs/engineEvent`）。
fn engine_event_payload(
    state: &str,
    pid: Option<u32>,
    api_port: Option<u16>,
    runtimes: &[String],
    error_code: Option<&str>,
    detail: Option<&str>,
) -> Value {
    let affected: Vec<&str> = runtimes
        .iter()
        .map(|runtime_id| {
            runtime_id
                .strip_prefix("rt-")
                .unwrap_or(runtime_id.as_str())
        })
        .collect();
    json!({
        "state": state,
        "pid": pid,
        "api_port": api_port,
        "affected_profile_ids": affected,
        "error_code": error_code,
        "detail": detail,
    })
}

async fn publish_engine_event(
    pool: &Option<SqlitePool>,
    events: &crate::events::EventRuntime,
    kind: &str,
    payload: &Value,
) {
    let Some(pool) = pool else {
        return;
    };
    if let Err(error) = crate::events::store::append(pool, events.limits(), kind, payload).await {
        tracing::warn!(
            kind,
            error = ?error,
            "cannot append the proxy engine event"
        );
    }
}

fn xray_binary(state: &AppState) -> PathBuf {
    std::env::var_os(XRAY_BIN_ENV).map_or_else(
        || state.data_root().join("xray").join("xray"),
        PathBuf::from,
    )
}

// ---------------------------------------------------------------------------
// 运行时持久化
// ---------------------------------------------------------------------------

async fn persist_started(
    pool: &SqlitePool,
    profile: &Profile,
    snapshot: &RuntimeSnapshot,
    proxy: Option<&runtime_store::ProxyBindings>,
) -> Result<(), ApiError> {
    let isolation = isolation_str(snapshot.isolation);
    let now = mien_server_timestamp();
    let key = proxy.and_then(|bindings| bindings.outbound_key.as_deref());
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    // 同一档案重放启动时不能重复计数：只有 key 真的变化才先释放旧引用。
    let previous: Option<String> =
        sqlx::query_scalar("SELECT proxy_outbound_key FROM runtimes WHERE profile_id=?1")
            .bind(&profile.id.0)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|error| ApiError::storage(&error))?
            .flatten();
    if previous.as_deref() != key && previous.is_some() {
        runtime_store::release_proxy_bindings_in(&mut transaction, &profile.id.0).await?;
    }
    sqlx::query(
        "INSERT INTO runtimes \
         (id, profile_id, state, mode, isolation, last_known_isolation, pid, pgid, proxy_port, proxy_inbound_tag, proxy_outbound_key, proxy_rule_tag, cdp_port, started_at, exit_code, last_error, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?13) \
         ON CONFLICT(profile_id) DO UPDATE SET \
           state=excluded.state, mode=excluded.mode, isolation=excluded.isolation, \
           last_known_isolation=excluded.last_known_isolation, pid=excluded.pid, pgid=excluded.pgid, \
           proxy_port=excluded.proxy_port, proxy_inbound_tag=excluded.proxy_inbound_tag, \
           proxy_outbound_key=excluded.proxy_outbound_key, proxy_rule_tag=excluded.proxy_rule_tag, \
           cdp_port=excluded.cdp_port, started_at=excluded.started_at, \
           exit_code=excluded.exit_code, last_error=excluded.last_error, updated_at=excluded.updated_at",
    )
    .bind(&snapshot.runtime_id)
    .bind(&profile.id.0)
    .bind(runtime_state_str(snapshot.state))
    .bind(profile.mode.as_str())
    .bind(isolation)
    .bind(snapshot.pid.map(i64::from))
    .bind(snapshot.pgid.map(i64::from))
    .bind(snapshot.proxy_port.map(i64::from))
    .bind(proxy.and_then(|bindings| bindings.inbound_tag.clone()))
    .bind(key)
    .bind(proxy.and_then(|bindings| bindings.rule_tag.clone()))
    .bind(snapshot.cdp_port.map(i64::from))
    .bind(&now)
    .bind(snapshot.exit_code.map(i64::from))
    .bind(snapshot.error_code.clone())
    .execute(&mut *transaction)
    .await
    .map_err(|error| ApiError::storage(&error))?;
    if let Some(key) = key {
        if previous.as_deref() != Some(key) {
            runtime_store::acquire_proxy_outbound_in(&mut transaction, key).await?;
        }
    }
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(())
}

/// 写入一次未进入 `running` 的启动结果。
///
/// 行必须与监督器写下的终态一致：就绪前内核自己退出是 `crashed`，并发取消是
/// `stopped`，其余是 `failed`。失败尝试不得覆盖 `last_known_isolation`；新行
/// 默认 `unknown`。终态行不保留 `pid`/`pgid`，也不保留 `proxy_*` 引用。
async fn persist_start_failure(
    pool: &SqlitePool,
    profile: &Profile,
    error_code: &str,
    snapshot: Option<&RuntimeSnapshot>,
) -> Result<(), ApiError> {
    let (state, exit_code) = match snapshot {
        // 监督器仍在启动/运行/停止：并发取消或更新的启动拥有该行，迟到的
        // 启动结果不得覆盖它。
        Some(snapshot) if !snapshot.state.is_terminal() => return Ok(()),
        Some(snapshot) if snapshot.state.is_terminal() => {
            (snapshot.state, snapshot.exit_code.map(i64::from))
        }
        _ => (RuntimeState::Failed, None),
    };
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    // 失败行是终态：先按非终态引用递减并清空绑定，再写终态。
    runtime_store::release_proxy_bindings_in(&mut transaction, &profile.id.0).await?;
    // 失败尝试不得覆盖 `last_known_isolation`；新行默认 `unknown`。
    sqlx::query(
        "INSERT INTO runtimes (id, profile_id, state, mode, isolation, last_known_isolation, exit_code, last_error, updated_at) \
         VALUES (?1, ?2, ?3, ?4, 'unknown', 'unknown', ?5, ?6, ?7) \
         ON CONFLICT(profile_id) DO UPDATE SET \
           state=excluded.state, mode=excluded.mode, isolation='unknown', \
           pid=NULL, pgid=NULL, exit_code=excluded.exit_code, \
           last_error=excluded.last_error, updated_at=excluded.updated_at",
    )
    .bind(view::runtime_id(&profile.id))
    .bind(&profile.id.0)
    .bind(runtime_state_str(state))
    .bind(profile.mode.as_str())
    .bind(exit_code)
    .bind(error_code)
    .bind(mien_server_timestamp())
    .execute(&mut *transaction)
    .await
    .map_err(|error| ApiError::storage(&error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(())
}

/// 写入一次停止结果。HTTP `stop` 与控制面优雅关闭共用这一份实现。
///
/// 只有确认停止（`stopped`）时才清空 `pid`/`pgid`；进程组未能确认退出时
/// （`stopping`）只写入观测到的状态与诊断，保留进程字段与端口租约，由启动
/// 对账继续处理。`last_known_isolation` 两条分支都不改写：它是上一次成功
/// `running` 的结论（`REQ-API-021`）。
pub(crate) async fn persist_stopped(
    pool: &SqlitePool,
    profile_id: &str,
    snapshot: &RuntimeSnapshot,
) -> Result<(), ApiError> {
    // 三个终态都不得保留 `proxy_*` 或仍计数的引用（REQ-RUNTIME-011 invariant）。
    let terminal = snapshot.state.is_terminal();
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    // 递减必须发生在行仍是非终态时；清空与状态写入同事务，重试看到空绑定。
    if terminal {
        runtime_store::release_proxy_bindings_in(&mut transaction, profile_id).await?;
    }
    let statement = if terminal {
        "UPDATE runtimes SET state=?1, isolation=?2, pid=NULL, pgid=NULL, exit_code=?3, \
         last_error=?4, updated_at=?5 WHERE profile_id=?6"
    } else {
        "UPDATE runtimes SET state=?1, isolation=?2, exit_code=?3, last_error=?4, \
         updated_at=?5 WHERE profile_id=?6"
    };
    sqlx::query(statement)
        .bind(runtime_state_str(snapshot.state))
        .bind(isolation_str(snapshot.isolation))
        .bind(snapshot.exit_code.map(i64::from))
        .bind(snapshot.error_code.clone())
        .bind(mien_server_timestamp())
        .bind(profile_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(())
}

/// 没有进程内快照时的幂等停止写入：行本来就是 `stopped`。
pub(crate) async fn persist_stopped_without_snapshot(
    pool: &SqlitePool,
    profile_id: &str,
) -> Result<(), ApiError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    runtime_store::release_proxy_bindings_in(&mut transaction, profile_id).await?;
    sqlx::query(
        "UPDATE runtimes SET state='stopped', pid=NULL, pgid=NULL, updated_at=?1 WHERE profile_id=?2",
    )
    .bind(mien_server_timestamp())
    .bind(profile_id)
    .execute(&mut *transaction)
    .await
    .map_err(|error| ApiError::storage(&error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(())
}

fn runtime_state_str(state: RuntimeState) -> &'static str {
    match state {
        RuntimeState::Starting => "starting",
        RuntimeState::Running => "running",
        RuntimeState::Stopping => "stopping",
        RuntimeState::Stopped => "stopped",
        RuntimeState::Crashed => "crashed",
        RuntimeState::Failed => "failed",
    }
}

// ---------------------------------------------------------------------------
// Control-plane restart reconciliation
// ---------------------------------------------------------------------------

/// Settle runtime rows left non-terminal by the previous control plane.
///
/// The supervisor only knows `runtime.json` under the data root: it stops the
/// leftovers it can attribute and reports a snapshot per row. Nothing wrote
/// those outcomes into `runtimes`, so a container restart used to leave a
/// phantom `running` row until a user touched the profile. This pass runs before
/// the listener binds and writes the reconciled state back.
///
/// `last_known_isolation` is deliberately untouched: it is the last successful
/// `running` verdict (`REQ-API-021`), and a restart must not erase history. A row
/// whose metadata disappeared entirely is settled as `crashed` rather than left
/// claiming `running`; the profile id is logged so an operator can tell that
/// apart from an observed kernel exit.
///
/// `AppState::open` is synchronous by contract (see `reconcile_imports`), so this
/// uses a one-shot runtime on a scoped thread instead of changing that contract.
pub fn reconcile_runtimes_on_boot(state: &AppState) {
    let Some(pool) = state.db().cloned() else {
        return;
    };
    let supervisor = state.supervisor().clone();
    let outcome = std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| ())?;
                runtime.block_on(async { reconcile_and_persist(&supervisor, &pool).await })
            })
            .join()
    });
    match outcome {
        Ok(Ok(count)) => tracing::info!(count, "runtime reconciliation finished"),
        Ok(Err(())) => {
            tracing::warn!("runtime reconciliation failed; runtime rows may still claim running")
        }
        Err(_) => tracing::warn!("runtime reconciliation panicked; runtime rows may be stale"),
    }
}

/// Reconcile, then persist. Returns the number of rows settled.
async fn reconcile_and_persist(
    supervisor: &mien_core::runtime::RuntimeSupervisor,
    pool: &SqlitePool,
) -> Result<usize, ()> {
    let outcomes = supervisor.reconcile().await.map_err(|_| ())?;
    let mut settled = 0usize;
    let mut covered: Vec<&str> = Vec::with_capacity(outcomes.len());
    for snapshot in &outcomes {
        covered.push(snapshot.profile_id.as_str());
        persist_reconciled(pool, snapshot).await?;
        settled += 1;
    }
    settled += persist_rows_without_metadata(pool, &covered).await?;
    Ok(settled)
}

/// Write one reconciled snapshot. Only a still-live, unattributable group keeps
/// `stopping`; it also keeps `pid`/`pgid`/`proxy_port` so the lease is not lost.
async fn persist_reconciled(pool: &SqlitePool, snapshot: &RuntimeSnapshot) -> Result<(), ()> {
    let terminal = snapshot.state.is_terminal();
    let mut transaction = pool.begin().await.map_err(|error| {
        tracing::warn!(profile_id = %snapshot.profile_id, %error, "cannot open the reconcile transaction");
    })?;
    // 终态行不得保留 `proxy_*` 或仍计数的引用：在写终态之前按当前（非终态）
    // 行递减并清空，两个动作同事务提交。
    if terminal {
        runtime_store::release_proxy_bindings_in(&mut transaction, &snapshot.profile_id)
            .await
            .map_err(|error| {
                tracing::warn!(
                    profile_id = %snapshot.profile_id,
                    code = error.code.as_str(),
                    "cannot release the reconciled runtime's proxy bindings"
                );
            })?;
    }
    let updated = if terminal {
        sqlx::query(
            "UPDATE runtimes SET state=?1, pid=NULL, pgid=NULL, isolation=?2, updated_at=?3 \
             WHERE profile_id=?4",
        )
        .bind(runtime_state_str(snapshot.state))
        .bind(isolation_str(snapshot.isolation))
        .bind(mien_server_timestamp())
        .bind(&snapshot.profile_id)
        .execute(&mut *transaction)
        .await
    } else {
        sqlx::query("UPDATE runtimes SET state=?1, isolation=?2, updated_at=?3 WHERE profile_id=?4")
            .bind(runtime_state_str(snapshot.state))
            .bind(isolation_str(snapshot.isolation))
            .bind(mien_server_timestamp())
            .bind(&snapshot.profile_id)
            .execute(&mut *transaction)
            .await
    };
    updated.map_err(|error| {
        tracing::warn!(profile_id = %snapshot.profile_id, %error, "cannot persist reconciled runtime");
    })?;
    transaction.commit().await.map_err(|error| {
        tracing::warn!(profile_id = %snapshot.profile_id, %error, "cannot commit the reconciled runtime");
    })
}

/// Rows that are still non-terminal but produced no reconciliation outcome: the
/// kernel cannot be claimed as running, and leaving `running` would be a false
/// readiness claim. List them so the operator sees a different cause from a
/// kernel the supervisor actually observed exiting.
async fn persist_rows_without_metadata(pool: &SqlitePool, covered: &[&str]) -> Result<usize, ()> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT profile_id FROM runtimes WHERE state NOT IN ('stopped','crashed','failed')",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| {
        tracing::warn!(%error, "cannot read runtime rows for reconciliation");
    })?;
    let mut settled = 0usize;
    for profile_id in rows {
        if covered.contains(&profile_id.as_str()) {
            continue;
        }
        tracing::warn!(
            profile_id = %profile_id,
            "runtime row has no runtime metadata after restart; settling it as stopped"
        );
        let mut transaction = pool.begin().await.map_err(|error| {
            tracing::warn!(%error, %profile_id, "cannot open the reconcile transaction");
        })?;
        runtime_store::release_proxy_bindings_in(&mut transaction, &profile_id)
            .await
            .map_err(|error| {
                tracing::warn!(
                    %profile_id,
                    code = error.code.as_str(),
                    "cannot release the orphaned runtime's proxy bindings"
                );
            })?;
        sqlx::query(
            "UPDATE runtimes SET state='stopped', pid=NULL, pgid=NULL, updated_at=?1 \
             WHERE profile_id=?2",
        )
        .bind(mien_server_timestamp())
        .bind(&profile_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| {
            tracing::warn!(%error, %profile_id, "cannot settle runtime row");
        })?;
        transaction.commit().await.map_err(|error| {
            tracing::warn!(%error, %profile_id, "cannot commit the reconciled runtime row");
        })?;
        settled += 1;
    }
    Ok(settled)
}

fn profile_status_str(status: ProfileStatus) -> &'static str {
    match status {
        ProfileStatus::Active => "active",
        ProfileStatus::Archived => "archived",
        ProfileStatus::Deleted => "deleted",
    }
}

pub(super) fn isolation_str(isolation: mien_core::runtime::Isolation) -> &'static str {
    match isolation {
        mien_core::runtime::Isolation::Enforced => "enforced",
        mien_core::runtime::Isolation::Unsandboxed => "unsandboxed",
        mien_core::runtime::Isolation::Unknown => "unknown",
    }
}

/// 服务端统一时间戳；与迁移和认证使用同一 `strftime` 文本格式。
fn mien_server_timestamp() -> String {
    crate::auth::session::now_timestamp()
}

// ---------------------------------------------------------------------------
// 共用辅助
// ---------------------------------------------------------------------------

fn repository(state: &AppState) -> Result<&SqliteProfileRepository, ApiError> {
    state.profiles().ok_or_else(|| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::InternalUnexpected,
            "The server has no writable profile storage.",
        )
    })
}

fn pool_for(state: &AppState) -> Result<&SqlitePool, ApiError> {
    state.db().ok_or_else(ApiError::internal)
}

fn manifest() -> Result<&'static CapabilityManifest, ApiError> {
    AppState::manifest().map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::KernelUnsupported,
            "The kernel capability manifest is unavailable.",
        )
    })
}

fn master_key(state: &AppState) -> Result<MasterKey, ApiError> {
    MasterKey::load(state.data_root()).map_err(|_| proxy_not_ready())
}

/// 读取档案；非法 ULID 与不存在同为 404（契约只暴露 `PROFILE_NOT_FOUND`）。
async fn load_profile(state: &AppState, id: &str) -> Result<Profile, ApiError> {
    let profile_id = ProfileId::from_string(id);
    if !profile_id.is_valid() {
        return Err(ApiError::not_found());
    }
    repository(state)?
        .get(&profile_id)
        .await
        .map_err(|error| match error.code() {
            ErrorCode::ProfileNotFound => ApiError::not_found(),
            _ => ApiError::from_core(error),
        })
}

/// 运行时非终态时拒绝会移动/删除目录的操作（`REQ-PROFILE-006`）。
async fn ensure_stopped(state: &AppState, profile: &Profile) -> Result<(), ApiError> {
    if let Some(snapshot) = state.supervisor().state(&view::runtime_id(&profile.id)) {
        if !snapshot.state.is_terminal() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::RuntimeConflict,
                "Stop the runtime before changing the profile lifecycle.",
            ));
        }
    }
    if let Some(row) = view::runtime_row(pool_for(state)?, &profile.id.0).await? {
        if !row.state.is_terminal() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::RuntimeConflict,
                "Stop the runtime before changing the profile lifecycle.",
            ));
        }
    }
    Ok(())
}

fn validate_name(name: &str) -> Result<(), ApiError> {
    let length = name.chars().count();
    if length == 0 || length > 120 {
        return Err(ApiError::validation("name", "must be 1-120 characters"));
    }
    Ok(())
}

fn validate_notes(notes: Option<&str>) -> Result<(), ApiError> {
    if notes.is_some_and(|notes| notes.chars().count() > 4000) {
        return Err(ApiError::validation(
            "notes",
            "must be at most 4000 characters",
        ));
    }
    Ok(())
}

fn validate_start_url(url: Option<&str>) -> Result<(), ApiError> {
    let Some(url) = url else {
        return Ok(());
    };
    if url.starts_with("https://") || url.starts_with("http://") || url.starts_with("about:") {
        Ok(())
    } else {
        Err(ApiError::validation(
            "start_url",
            "must start with https://, http:// or about:",
        ))
    }
}

fn validate_tags(tags: &[String]) -> Result<(), ApiError> {
    if tags.len() > 32 {
        return Err(ApiError::validation("tags", "must contain at most 32 tags"));
    }
    let mut seen: Vec<&String> = Vec::with_capacity(tags.len());
    for tag in tags {
        let length = tag.chars().count();
        if length == 0 || length > 64 {
            return Err(ApiError::validation(
                "tags",
                "each tag must be 1-64 characters",
            ));
        }
        if seen.contains(&tag) {
            return Err(ApiError::validation("tags", "must not contain duplicates"));
        }
        seen.push(tag);
    }
    Ok(())
}

fn valid_kernel_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

async fn ensure_group(pool: &SqlitePool, group_id: &str) -> Result<(), ApiError> {
    validate_ulid(group_id, "group_id")?;
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM groups WHERE id=?1")
        .bind(group_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    if exists.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::GroupNotFound,
            "No such group.",
        ));
    }
    Ok(())
}

async fn ensure_tags_exist(pool: &SqlitePool, tags: &[String]) -> Result<(), ApiError> {
    for tag in tags {
        let exists: Option<String> = sqlx::query_scalar("SELECT id FROM tags WHERE name=?1")
            .bind(tag)
            .fetch_optional(pool)
            .await
            .map_err(|error| ApiError::storage(&error))?;
        if exists.is_none() {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::TagNotFound,
                "No such tag.",
            ));
        }
    }
    Ok(())
}

async fn ensure_proxy(pool: &SqlitePool, proxy_id: &str) -> Result<(), ApiError> {
    if !ProfileId::from_string(proxy_id).is_valid() {
        return Err(ApiError::validation("proxy_id", "must be a valid ULID"));
    }
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM proxies WHERE id=?1")
        .bind(proxy_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    if exists.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::ProxyNotFound,
            "No such proxy.",
        ));
    }
    Ok(())
}

/// 写入 `group_id` 与标签关联。
async fn write_relations(
    pool: &SqlitePool,
    profile_id: &str,
    group_id: Option<&str>,
    tags: &[String],
) -> Result<(), ApiError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    sqlx::query("UPDATE profiles SET group_id=?1 WHERE id=?2")
        .bind(group_id)
        .bind(profile_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    sqlx::query("DELETE FROM profile_tags WHERE profile_id=?1")
        .bind(profile_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    for tag in tags {
        sqlx::query(
            "INSERT OR IGNORE INTO profile_tags (profile_id, tag_id) SELECT ?1, id FROM tags WHERE name=?2",
        )
        .bind(profile_id)
        .bind(tag)
        .execute(&mut *transaction)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    }
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(())
}

/// 解析本次启动的内核可执行文件与摘要。
fn resolve_kernel(
    state: &AppState,
    profile: &Profile,
    manifest: &CapabilityManifest,
) -> Result<(PathBuf, String), ApiError> {
    let path = match state.kernel_bin() {
        Some(path) => path.to_path_buf(),
        None => {
            let mut candidates = Vec::new();
            for version in [&profile.kernel_version, &manifest.kernel_version] {
                for name in ["Chromium.app/Contents/MacOS/Chromium", "Chromium", "chrome"] {
                    candidates.push(
                        state
                            .data_root()
                            .join("kernels")
                            .join(version)
                            .join(platform_triplet())
                            .join(name),
                    );
                }
            }
            candidates
                .into_iter()
                .find(|candidate| candidate.is_file())
                .ok_or_else(|| {
                    ApiError::from_core(CoreError::validation(
                        ErrorCode::KernelNotFound,
                        "kernel executable is missing",
                    ))
                })?
        }
    };
    if !path.is_file() {
        return Err(ApiError::from_core(CoreError::validation(
            ErrorCode::KernelNotFound,
            "kernel executable is missing",
        )));
    }
    let sha256 = mien_core::kernel::registry::binary_sha256(&path).map_err(ApiError::from_core)?;
    Ok((path, sha256))
}

/// 当前宿主的平台三元组；内核安装与引擎准入都按它选记录。
pub(crate) fn platform_triplet() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(target_os = "macos") {
        "macos-x86_64"
    } else {
        "linux-x86_64"
    }
}

/// 解析 JSON 请求体；未知字段、类型错误与超限都返回 422。
///
/// # Errors
/// 请求体不是合法 JSON 或不匹配 DTO。
pub fn parse_body<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(ApiError::validation("body", "is too large"));
    }
    serde_json::from_slice(body)
        .map_err(|error| ApiError::validation("body", format!("is not a valid request: {error}")))
}

/// `204 No Content` 响应。
pub fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

/// `201 Created` + JSON。
pub fn created<T: Serialize>(body: &T) -> Response {
    (StatusCode::CREATED, Json(body)).into_response()
}

/// `200 OK` + JSON。
pub fn ok<T: Serialize>(body: &T) -> Response {
    (StatusCode::OK, Json(body)).into_response()
}

/// `202 Accepted` + JSON。
pub fn accepted<T: Serialize>(body: &T) -> Response {
    (StatusCode::ACCEPTED, Json(body)).into_response()
}

/// 写一条成功的审计事件；失败只记日志，不影响已完成的业务动作。
///
/// `target` 忠实反映被操作对象：档案级事件用 `profile:<id>`，由
/// [`crate::auth::record_audit`] 据此填 `profile_id`；导入等批级事件用 `profiles`。
/// `action` 与 `event_type` 同值，与导出/导入路径的既有约定一致。
/// 审计只记非敏感元数据：口令、载荷正文、指纹种子与凭据都不进入。
pub(super) async fn audit(
    state: &AppState,
    event_type: &str,
    target: &str,
    request_id: &str,
    metadata: Value,
) {
    let Some(pool) = state.db() else {
        return;
    };
    record_audit(
        pool,
        AuditEvent {
            actor: crate::auth::ADMIN_ACCOUNT,
            event_type,
            action: event_type,
            target,
            result: "success",
            request_id,
            metadata,
        },
    )
    .await;
}

/// 删除请求的 `permanent` 查询参数。
///
/// # Errors
/// 非布尔值或未知查询字段。
pub fn parse_permanent(params: &BTreeMap<String, String>) -> Result<bool, ApiError> {
    if let Some(field) = params.keys().find(|key| key.as_str() != "permanent") {
        return Err(ApiError::validation(field, "is not a supported parameter"));
    }
    match params.get("permanent").map(String::as_str) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ApiError::validation("permanent", "must be true or false")),
    }
}

#[cfg(test)]
mod tests {
    use mien_core::fingerprint::spec::SCHEMA_VERSION;

    use super::*;

    fn input(languages: Vec<String>, timezone: &str) -> FingerprintInput {
        FingerprintInput {
            schema_version: SCHEMA_VERSION,
            platform: Platform::Macos,
            platform_version: "14.5".to_owned(),
            brand: "Edge".to_owned(),
            brand_version: "148.0.0.0".to_owned(),
            hardware_concurrency: 12,
            languages,
            timezone: timezone.to_owned(),
            window: Window {
                width: 1280,
                height: 720,
            },
            spoof: None,
            webrtc: Webrtc {
                disable_non_proxied_udp: true,
            },
            network: Network {
                doh_mode: "disabled".to_owned(),
                ipv6_mode: "block".to_owned(),
            },
        }
    }

    // VER-FP-006
    #[test]
    fn a_created_profile_persists_the_normalized_locale() {
        let spec = input(vec!["EN-us".to_owned()], "US/Pacific")
            .into_spec(Some(424242))
            .expect("valid input");
        assert_eq!(spec.seed, 424242);
        assert_eq!(spec.languages, ["en-US"]);
        assert_eq!(spec.timezone, "America/Los_Angeles");
    }

    // VER-FP-013
    #[test]
    fn an_imported_v1_spec_is_migrated_before_it_is_stored() {
        let value = serde_json::json!({
            "schema_version": 1,
            "seed": 424242,
            "platform": "macos",
            "platform_version": "14.5",
            "brand": "Edge",
            "brand_version": "148.0.0.0",
            "hardware_concurrency": 12,
            "languages": ["EN-us"],
            "timezone": "US/Pacific",
            "window": {"width": 1280, "height": 720},
            "webrtc": {"disable_non_proxied_udp": true},
            "network": {"doh_mode": "disabled", "ipv6_mode": "block"}
        });
        let spec = payload::fingerprint_spec(&value).expect("migratable");
        assert_eq!(spec.schema_version, SCHEMA_VERSION);
        assert_eq!(spec.seed, 424242);
        assert_eq!(spec.languages, ["en-US"]);
        assert_eq!(spec.timezone, "America/Los_Angeles");
    }

    #[test]
    fn a_shared_display_is_disclosed_and_a_desktop_is_not() {
        let manifest = vec!["known issue".to_owned()];
        let shared = deployment_limitations(&manifest, true);
        assert!(
            shared
                .iter()
                .any(|line| line.contains("shared X11 display")),
            "{shared:?}"
        );
        assert!(shared.contains(&"known issue".to_owned()));
        assert_eq!(deployment_limitations(&manifest, false), manifest);
    }

    // VER-RUNTIME-002
    /// 就绪前退出必须落库为 `crashed`：行与监督器终态一致，退出码被记录，
    /// 终态行不保留 `pid`/`pgid`，失败尝试也不得改写 `last_known_isolation`。
    #[test]
    fn a_readiness_exit_is_persisted_as_crashed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let pool = mien_core::storage::open_and_migrate(&directory.path().join("mien.db"))
            .expect("migrate");
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(persist_crashed_and_assert(&pool));
    }

    /// The async half of [`a_readiness_exit_is_persisted_as_crashed`].
    async fn persist_crashed_and_assert(pool: &SqlitePool) {
        let profile = Profile {
            id: ProfileId::new(),
            name: "readiness-exit".into(),
            status: ProfileStatus::Active,
            fingerprint: FingerprintSpec::fresh(Platform::Macos).expect("spec"),
            start_url: None,
            notes: None,
            kernel_version: "148".into(),
            mode: ProfileMode::Headful,
            automation_api: true,
            proxy_id: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            archived_at: None,
            deleted_at: None,
            deletion_error: None,
        };
        sqlx::query(
            "INSERT INTO profiles (id,name,fingerprint_json,fingerprint_schema,kernel_version,mode,status,automation_api,created_at,updated_at) \
             VALUES (?1,'readiness-exit','{}',1,'148','headful','active',1,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .bind(&profile.id.0)
        .execute(pool)
        .await
        .expect("profile row");
        // 上一次尝试留下的非终态行带进程字段：终态写入必须清掉它们。
        sqlx::query(
            "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,pid,pgid,updated_at) \
             VALUES (?1,?2,'running','headful','enforced','enforced',4242,4242,'2026-01-01T00:00:00.000Z')",
        )
        .bind(format!("rt-{}", profile.id.0))
        .bind(&profile.id.0)
        .execute(pool)
        .await
        .expect("runtime row");
        let snapshot = RuntimeSnapshot {
            runtime_id: format!("rt-{}", profile.id.0),
            profile_id: profile.id.0.clone(),
            state: RuntimeState::Crashed,
            mode: ProfileMode::Headful,
            isolation: mien_core::runtime::Isolation::Enforced,
            direct: true,
            reduced_assurance: true,
            ua_scope: None,
            pid: None,
            pgid: None,
            cdp_port: None,
            proxy_port: None,
            exit_code: Some(7),
            error_code: Some("RUNTIME_CDP_TIMEOUT".into()),
        };

        persist_start_failure(pool, &profile, "RUNTIME_CDP_TIMEOUT", Some(&snapshot))
            .await
            .expect("persist the terminal state");

        let row = sqlx::query(
            "SELECT state,pid,pgid,exit_code,last_error,isolation,last_known_isolation \
             FROM runtimes WHERE profile_id=?1",
        )
        .bind(&profile.id.0)
        .fetch_one(pool)
        .await
        .expect("runtime row");
        assert_eq!(row.get::<String, _>("state"), "crashed");
        assert_eq!(row.get::<Option<i64>, _>("pid"), None);
        assert_eq!(row.get::<Option<i64>, _>("pgid"), None);
        assert_eq!(row.get::<Option<i64>, _>("exit_code"), Some(7));
        assert_eq!(
            row.get::<Option<String>, _>("last_error").as_deref(),
            Some("RUNTIME_CDP_TIMEOUT")
        );
        assert_eq!(row.get::<String, _>("isolation"), "unknown");
        assert_eq!(
            row.get::<String, _>("last_known_isolation"),
            "enforced",
            "a failed attempt must not rewrite the last successful verdict"
        );
    }

    /// `proxy.engine.*` 事件必须满足契约
    ///（`docs/contracts/events.schema.json#/$defs/engineEvent`）：`state` 与
    /// `pid` 必填、`pid` 可为 null，且不允许额外字段。
    #[test]
    fn engine_events_carry_the_contract_payload() {
        let failed = engine_event_payload(
            "failed",
            None,
            Some(1080),
            &["rt-6b1c".to_owned()],
            Some(ErrorCode::ProxyEngineCrashed.as_str()),
            Some("shared proxy engine rebuild window exhausted"),
        );
        assert_eq!(
            failed,
            json!({
                "state": "failed",
                "pid": null,
                "api_port": 1080,
                "affected_profile_ids": ["6b1c"],
                "error_code": "PROXY_ENGINE_CRASHED",
                "detail": "shared proxy engine rebuild window exhausted",
            })
        );
        let rebuilt = engine_event_payload("rebuilt", Some(4242), Some(1080), &[], None, None);
        assert_eq!(rebuilt["state"], "rebuilt");
        assert_eq!(rebuilt["pid"], 4242);
        assert_eq!(rebuilt["affected_profile_ids"], json!([]));
        assert_eq!(rebuilt["error_code"], Value::Null);
    }
}
