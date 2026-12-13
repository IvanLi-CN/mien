//! `/api/v1/kernels*` 路由与处理函数。
//!
//! 契约声明了两个操作：列出已装内核（`kernelsList`）与切换新档案默认内核
//! （`kernelsActivate`）。顺序与档案路由一致：认证（中间件）→ scope →
//! 资源存在性 → 状态冲突。
//!
//! `activate` 只改变"新档案默认内核"，不触碰已有档案绑定：绑定只能经
//! `migrate-kernel` 逐个迁移，这条边界写在契约的 204 描述里。

use axum::Router;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use mien_core::error::{CoreError, ErrorCode};
use mien_core::kernel::installs;
use serde::Serialize;
use serde_json::{Value, json};

use crate::RequestId;
use crate::auth::{AuditEvent, Principal, record_audit};
use crate::events::store;
use crate::profiles::{ApiError, no_content, ok};
use crate::state::AppState;

/// 契约里两个内核操作都要求 `kernels.manage`。
const SCOPE: &str = "kernels.manage";

/// 全部 `/api/v1/kernels*` 路由。
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/kernels", get(list))
        .route("/api/v1/kernels/expectation", get(expectation))
        .route("/api/v1/kernels/{version}/activate", post(activate))
}

/// 契约 `Kernel`：安装记录 + 随安装留存的能力清单。
///
/// 清单里的 `flags`、UA patch、已知问题、沙箱与网络能力都来自
/// `manifest_json` 列，不在这里重新推导，免得与准入解析出现两份事实。
#[derive(Debug, Serialize)]
struct KernelView {
    version: String,
    platform: String,
    active: bool,
    flags: Value,
    headless_chrome_ua_patch: bool,
    known_issues: Vec<String>,
    limitations: Vec<String>,
    asset_sha256: String,
    binary_sha256: Option<String>,
    sandbox_kind: String,
    network_controls: Value,
}

impl KernelView {
    /// 从安装记录构造契约 `Kernel`。
    ///
    /// 清单在登记时已由 `manifest_json` 校验并序列化，这里若解析失败说明库内
    /// 数据损坏。此时不能编造 `sandbox_kind`：契约是枚举，而 `none` 会被读成
    /// "无沙箱"，属于错误的安全承诺。宁可让这一页失败。
    ///
    /// # Errors
    /// `manifest_json` 不是合法能力清单。
    fn from_record(record: &installs::KernelInstallRecord) -> Result<Self, CoreError> {
        let manifest: mien_core::fingerprint::capability::CapabilityManifest =
            serde_json::from_str(&record.manifest_json).map_err(|_| {
                CoreError::validation(
                    ErrorCode::StorageIntegrityFailed,
                    format!(
                        "kernel {} on {} has an unreadable manifest",
                        record.version, record.platform
                    ),
                )
            })?;
        Ok(Self {
            version: record.version.clone(),
            platform: record.platform.clone(),
            active: record.active,
            flags: json!(manifest.flags),
            headless_chrome_ua_patch: manifest.headless_chrome_ua_patch,
            known_issues: manifest.known_issues,
            limitations: manifest.limitations,
            asset_sha256: record.asset_sha256.clone(),
            binary_sha256: record.binary_sha256.clone(),
            sandbox_kind: manifest.sandbox_kind,
            network_controls: json!(manifest.network_controls),
        })
    }
}

fn require_scope(principal: &Principal) -> Result<(), ApiError> {
    principal.require_scope(SCOPE).map_err(|error| ApiError {
        status: error.status,
        code: error.code,
        message: error.message.to_owned(),
        retryable: error.retryable,
        details: error.details,
    })
}

async fn list(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    if let Err(error) = require_scope(&principal) {
        return error.into_response(&request_id);
    }
    let Some(pool) = state.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match installs::list(pool).await {
        Ok(records) => {
            let mut view = Vec::with_capacity(records.len());
            for record in &records {
                match KernelView::from_record(record) {
                    Ok(entry) => view.push(entry),
                    Err(error) => return ApiError::from_core(error).into_response(&request_id),
                }
            }
            ok(&view)
        }
        Err(error) => ApiError::from_core(error).into_response(&request_id),
    }
}

/// 清单要求的内核版本、平台与资产摘要。
///
/// 桌面端有同名 IPC 命令。Web 端缺它时，档案表单无法判断宿主平台，只能退回
/// 一个跨系统占位画像——而那种画像在启动时会被 `FINGERPRINT_INVALID` 拒绝，
/// 表现为「能创建、一点启动就失败」。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExpectationView {
    version: String,
    platform: String,
    asset_sha256: String,
}

async fn expectation(
    Extension(principal): Extension<Principal>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    if let Err(error) = require_scope(&principal) {
        return error.into_response(&request_id);
    }
    match AppState::manifest() {
        Ok(manifest) => ok(&ExpectationView {
            version: manifest.kernel_version.clone(),
            platform: manifest.platform.clone(),
            asset_sha256: manifest.sha256.clone(),
        }),
        Err(code) => ApiError::from_core(CoreError::validation(
            ErrorCode::StorageIntegrityFailed,
            format!("the kernel manifest is unavailable: {code}"),
        ))
        .into_response(&request_id),
    }
}

async fn activate(
    State(state): State<AppState>,
    Extension(principal): Extension<Principal>,
    Extension(request_id): Extension<RequestId>,
    Path(version): Path<String>,
) -> Response {
    if let Err(error) = require_scope(&principal) {
        return error.into_response(&request_id);
    }
    let Some(pool) = state.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let platform = crate::profiles::platform_triplet();
    let record = match installs::lookup(pool, &version, platform).await {
        Ok(Some(record)) => record,
        Ok(None) => {
            return ApiError::from_core(mien_core::error::CoreError::validation(
                mien_core::error::ErrorCode::KernelVersionNotFound,
                format!("kernel {version} is not installed for {platform}"),
            ))
            .into_response(&request_id);
        }
        Err(error) => return ApiError::from_core(error).into_response(&request_id),
    };

    // 复用 `record` 的激活语义：先失效同平台其他版本，再写回本行。
    let activated = installs::KernelInstallRecord {
        active: true,
        ..record
    };
    if let Err(error) = installs::record(pool, &activated).await {
        return ApiError::from_core(error).into_response(&request_id);
    }

    record_audit(
        pool,
        AuditEvent {
            actor: crate::auth::ADMIN_ACCOUNT,
            event_type: "kernel.activated",
            action: "kernel.activated",
            target: &format!("kernel:{version}"),
            result: "success",
            request_id: request_id.as_str(),
            metadata: json!({ "version": version, "platform": platform }),
        },
    )
    .await;

    if let Err(error) = store::append(
        pool,
        state.events().limits(),
        "kernel.activated",
        &json!({ "version": version, "platform": platform }),
    )
    .await
    {
        tracing::warn!(
            request_id = request_id.as_str(),
            version = version.as_str(),
            error = ?error,
            "cannot append the kernel activation event"
        );
    }

    no_content()
}
