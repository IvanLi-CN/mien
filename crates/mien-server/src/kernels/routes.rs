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
    fn from_record(record: &installs::KernelInstallRecord) -> Self {
        // 清单是安装时校验过的，正常不会坏；坏行退化为空集合，避免整页 500。
        let manifest: Option<mien_core::fingerprint::capability::CapabilityManifest> =
            serde_json::from_str(&record.manifest_json).ok();
        let (
            flags,
            headless_chrome_ua_patch,
            known_issues,
            limitations,
            sandbox_kind,
            network_controls,
        ) = match manifest {
            Some(manifest) => (
                json!(manifest.flags),
                manifest.headless_chrome_ua_patch,
                manifest.known_issues,
                manifest.limitations,
                manifest.sandbox_kind,
                json!(manifest.network_controls),
            ),
            None => (
                json!({}),
                false,
                Vec::new(),
                Vec::new(),
                "unknown".to_owned(),
                json!({}),
            ),
        };
        Self {
            version: record.version.clone(),
            platform: record.platform.clone(),
            active: record.active,
            flags,
            headless_chrome_ua_patch,
            known_issues,
            limitations,
            asset_sha256: record.asset_sha256.clone(),
            binary_sha256: record.binary_sha256.clone(),
            sandbox_kind,
            network_controls,
        }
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
            let view: Vec<KernelView> = records.iter().map(KernelView::from_record).collect();
            ok(&view)
        }
        Err(error) => ApiError::from_core(error).into_response(&request_id),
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
