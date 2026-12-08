//! Tauri 命令注册表。每个命令是薄适配器，直接进入 `mien-core` 用例。
//!
//! 命名固定为 `<domain>_<action>`，参数与返回值用 `rename_all = "camelCase"`（ADR-0008）。
//! 失败统一返回 `{ code, message }`，`code` 是 `CoreError::code_str()`。

use serde::Serialize;
use tauri::State;

use mien_core::CoreError;
use mien_core::error::ErrorCode;
use mien_core::ports::proxy::{ProxyInput, ProxyKind, ProxyPage, ProxyPatch, ProxyView};
use mien_core::proxy::share_link::ProxyDraftResponse;
use mien_core::storage::profile::export::{Format, Passphrase};

use crate::state::{
    AppState, CapabilityView, CreateProfileInput, ImportResultView, LogTailView, ProfileFilter,
    ProfileListView, ProfileView, ProxyCheck, RuntimeStartView, RuntimeStatusView,
    UpdateProfileInput,
};

/// 命令失败载荷：稳定错误码 + 人类可读诊断。
#[derive(Debug, Clone, Serialize)]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl From<CoreError> for CommandError {
    fn from(error: CoreError) -> Self {
        Self {
            code: error.code_str().to_owned(),
            message: error.to_string(),
        }
    }
}

type CommandResult<T> = Result<T, CommandError>;

/// 应用版本信息，供壳层首帧展示。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub schema_version: u32,
}

/// 返回应用名、版本与已应用的迁移版本。
#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        schema_version: state.schema_version(),
    }
}

/// 部署形状（`UI-017`）：桌面端没有 Token、查看器与部署限制。
///
/// 只回 `hostKind`，因为其余三项都是服务端专属；前端据此整块隐藏，
/// 不必靠"字段缺失"去猜。
#[derive(Debug, Serialize)]
pub struct DesktopDeploymentView {
    /// 与 HTTP 契约同名的 snake_case，前端只需一套类型。
    pub host_kind: &'static str,
    /// `PRD-NFR-006`：更新检查必须可关闭。`false` 时应用不得发起任何更新请求。
    ///
    /// 当前没有接入 Tauri 的 updater 插件，所以即使为 `true` 也不会真的去查；
    /// 但开关本身必须存在且可观测——「不可关闭的检查」才是这条判据要禁止的。
    pub update_check_enabled: bool,
}

/// 更新检查开关；`off`/`0`/`false` 关闭，其余（含未设置）视为开启。
const UPDATE_CHECK_ENV: &str = "MIEN_UPDATE_CHECK";

fn update_check_enabled() -> bool {
    parse_update_check(std::env::var(UPDATE_CHECK_ENV).ok().as_deref())
}

/// 解析开关取值。未设置视为开启；任何明确的否定词都关闭。
///
/// 拆成纯函数是为了可测：读环境变量在并行测试里不可靠，而这里要钉的正是
/// 「哪些取值算关」这张表。
fn parse_update_check(value: Option<&str>) -> bool {
    match value {
        None => true,
        Some(text) => !matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no" | "disabled"
        ),
    }
}

#[tauri::command]
pub fn deployment_settings() -> DesktopDeploymentView {
    DesktopDeploymentView {
        host_kind: "desktop",
        update_check_enabled: update_check_enabled(),
    }
}

/// 档案分页列表；`status` 过滤生命周期状态，省略时列出全部。
#[tauri::command]
pub async fn profiles_list(
    state: State<'_, AppState>,
    filter: Option<ProfileFilter>,
    // 兼容旧调用方：顶层参数仍被接受，优先取 `filter`。
    limit: Option<u32>,
    cursor: Option<String>,
    status: Option<String>,
) -> CommandResult<ProfileListView> {
    let mut filter = filter.unwrap_or_default();
    filter.limit = filter.limit.or(limit);
    filter.cursor = filter.cursor.or(cursor);
    filter.status = filter.status.or(status);
    Ok(state.list_profiles_filtered(filter).await?)
}

/// 内核能力清单：UI 只渲染这里声明的开关与取值（PRD-FR-012），
/// 并在这里拿到宿主绑定限制的原文（PRD-FR-015）。
#[tauri::command]
pub fn kernel_capabilities(state: State<'_, AppState>) -> CapabilityView {
    state.capabilities()
}

/// 单个档案。
#[tauri::command]
pub async fn profiles_get(state: State<'_, AppState>, id: String) -> CommandResult<ProfileView> {
    Ok(state.get_profile(&id).await?)
}

/// 创建档案；`fingerprint` 缺省时使用 macOS 新规格。
#[tauri::command]
pub async fn profiles_create(
    state: State<'_, AppState>,
    input: CreateProfileInput,
) -> CommandResult<ProfileView> {
    Ok(state.create_profile(input).await?)
}

/// 更新档案；`patch` 只修改给出的字段。
#[tauri::command]
pub async fn profiles_update(
    state: State<'_, AppState>,
    id: String,
    patch: UpdateProfileInput,
) -> CommandResult<ProfileView> {
    Ok(state.update_profile(&id, patch).await?)
}

/// 启动档案运行时，返回 `disclosures`。
#[tauri::command]
pub async fn runtime_start(
    state: State<'_, AppState>,
    profile_id: String,
    // 启动输入（`REQ-FP-008`）：调用方显式代表用户确认跨系统画像。
    // 缺省为 `false`，不是静默确认。
    confirm_cross_system: Option<bool>,
) -> CommandResult<RuntimeStartView> {
    Ok(state
        .start_runtime(&profile_id, confirm_cross_system.unwrap_or(false))
        .await?)
}

/// 停止档案运行时；未启动时幂等返回 `stopped`。
#[tauri::command]
pub async fn runtime_stop(
    state: State<'_, AppState>,
    profile_id: String,
) -> CommandResult<RuntimeStatusView> {
    Ok(state.stop_runtime(&profile_id).await?)
}

/// 读取档案运行时状态。
#[tauri::command]
pub async fn runtime_status(
    state: State<'_, AppState>,
    profile_id: String,
) -> CommandResult<RuntimeStatusView> {
    Ok(state.runtime_status(&profile_id).await?)
}

/// 审计筛选入参；字段名与 `auditList` 契约一致。
#[derive(Debug, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct AuditFilterInput {
    #[serde(default)]
    pub event_type: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

/// 审计事件一页（`UI-013`）：与 `auditList` 契约同形。
///
/// `next_cursor` 是不透明字符串（`hex(created_at \x1f id)`），与 HTTP 端点由
/// `mien_core::storage::cursor` 生成同一编码，界面在两宿主上翻页行为一致。
#[derive(Debug, Serialize)]
pub struct AuditPageView {
    pub items: Vec<mien_core::storage::audit::AuditRow>,
    pub next_cursor: Option<String>,
}

/// 审计事件一页（`UI-013`）。
#[tauri::command]
pub async fn audit_events(
    state: State<'_, AppState>,
    filter: Option<AuditFilterInput>,
    cursor: Option<String>,
    limit: Option<u32>,
) -> CommandResult<AuditPageView> {
    let filter = filter.unwrap_or_default();
    let page = state
        .audit_events(
            mien_core::storage::audit::AuditFilter {
                action: filter.action,
                event_type: filter.event_type,
                profile_id: filter.profile_id,
                from: filter.from,
                to: filter.to,
            },
            // 畸形游标按空页处理并不诚实：明确报参数错误，让调用方修请求。
            cursor
                .map(|text| {
                    mien_core::storage::cursor::decode(&text)
                        .map(|parts| mien_core::storage::audit::AuditCursor {
                            created_at: parts.key,
                            id: parts.id,
                        })
                        .ok_or_else(|| {
                            CommandError::from(CoreError::validation(
                                ErrorCode::ValidationFailed,
                                "cursor",
                            ))
                        })
                })
                .transpose()?,
            limit.unwrap_or(100),
        )
        .await?;
    // 续页游标取本页最后一行；没有更多时不给。
    let next_cursor = page
        .has_more
        .then(|| {
            page.rows
                .last()
                .map(|row| mien_core::storage::cursor::encode(&row.created_at, &row.id))
        })
        .flatten();
    Ok(AuditPageView {
        items: page.rows,
        next_cursor,
    })
}

/// 档案的有界、脱敏日志尾部（`RT-025` / `UI-021`）。
#[tauri::command]
pub async fn profile_logs(
    state: State<'_, AppState>,
    profile_id: String,
    limit: Option<usize>,
) -> CommandResult<LogTailView> {
    Ok(state.profile_logs(&profile_id, limit).await?)
}

#[cfg(test)]
mod tests {
    use super::CommandError;
    use mien_core::CoreError;
    use mien_core::error::ErrorCode;

    /// `PRD-NFR-006`：更新检查必须可关闭。
    ///
    /// 判据针对的是「用户无法拒绝的检查」，所以每个明确的否定写法都必须生效，
    /// 而缺省（未设置）保持开启——静默关闭会让这个开关形同虚设。
    #[test]
    fn the_update_check_switch_can_be_turned_off() {
        for value in ["off", "OFF", "0", "false", "no", "disabled", " Off "] {
            assert!(
                !super::parse_update_check(Some(value)),
                "{value:?} must disable the update check"
            );
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                super::parse_update_check(Some(value)),
                "{value:?} must leave the update check enabled"
            );
        }
        assert!(
            super::parse_update_check(None),
            "unset must default to enabled, otherwise the switch defaults to privacy-off"
        );
    }

    #[test]
    fn command_error_carries_the_stable_code() {
        let error = CommandError::from(CoreError::validation(
            ErrorCode::KernelNotFound,
            "kernel executable is missing",
        ));
        assert_eq!(error.code, "KERNEL_NOT_FOUND");
        assert_eq!(error.message, "kernel executable is missing");
    }
}

/// 内核安装视图，字段取自 `kernel_installs`。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelInstallView {
    pub version: String,
    pub platform: String,
    pub path: String,
    pub asset_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_sha256: Option<String>,
    pub active: bool,
    pub installed_at: String,
}

impl From<mien_core::kernel::installs::KernelInstallRecord> for KernelInstallView {
    fn from(install: mien_core::kernel::installs::KernelInstallRecord) -> Self {
        Self {
            version: install.version,
            platform: install.platform,
            path: install.path,
            asset_sha256: install.asset_sha256,
            binary_sha256: install.binary_sha256,
            active: install.active,
            installed_at: install.installed_at,
        }
    }
}

/// 清单要求的内核版本、平台与资产摘要；UI 用它说明"该装什么"。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelExpectationView {
    pub version: String,
    pub platform: String,
    pub asset_sha256: String,
}

/// 返回清单声明的内核期望值。
#[tauri::command]
pub fn kernels_expectation(state: State<'_, AppState>) -> KernelExpectationView {
    KernelExpectationView {
        version: state.manifest_kernel_version(),
        platform: state.manifest_platform(),
        asset_sha256: state.manifest_asset_sha256(),
    }
}

/// 运行时事件流：本次进程内发生过的启动、停止、崩溃与重启。
#[tauri::command]
pub fn events_list(state: State<'_, AppState>) -> Vec<mien_core::runtime::RuntimeEvent> {
    state.runtime_events()
}

/// 已登记的内核安装，活跃版本在前。
#[tauri::command]
pub async fn kernels_list(state: State<'_, AppState>) -> CommandResult<Vec<KernelInstallView>> {
    let installs = mien_core::kernel::installs::list(state.pool()).await?;
    Ok(installs.into_iter().map(Into::into).collect())
}

/// 登记一次内核安装：资产摘要必须与清单一致。
///
/// 解包后的可执行文件摘要另由 `kernel_record_executable` 写入。
#[tauri::command]
pub async fn kernel_install(
    state: State<'_, AppState>,
    version: String,
    executable: String,
    asset_sha256: String,
) -> CommandResult<KernelInstallView> {
    let install = state
        .install_kernel(&version, std::path::Path::new(&executable), &asset_sha256)
        .await?;
    Ok(install.into())
}

/// 记录解包后可执行文件的摘要；运行时校验只比对这个值。
#[tauri::command]
pub async fn kernel_record_executable(
    state: State<'_, AppState>,
    version: String,
    executable: String,
) -> CommandResult<KernelInstallView> {
    let install = state
        .record_kernel_executable(&version, std::path::Path::new(&executable))
        .await?;
    Ok(install.into())
}

/// 切换新档案默认内核；不动已有档案绑定。
#[tauri::command]
pub async fn kernel_activate(
    state: State<'_, AppState>,
    version: String,
) -> CommandResult<KernelInstallView> {
    let install = state.activate_kernel(&version).await?;
    Ok(install.into())
}

/// 复制档案：新种子、新数据目录。
#[tauri::command]
pub async fn profiles_duplicate(
    state: State<'_, AppState>,
    id: String,
    copy_fingerprint: Option<bool>,
) -> CommandResult<ProfileView> {
    Ok(state
        .duplicate_profile(&id, copy_fingerprint.unwrap_or(false))
        .await?)
}

/// 归档档案；运行中的档案必须先停止。
#[tauri::command]
pub async fn profiles_archive(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<ProfileView> {
    Ok(state.archive_profile(&id).await?)
}

/// 从归档恢复。
#[tauri::command]
pub async fn profiles_restore(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<ProfileView> {
    Ok(state.restore_profile(&id).await?)
}

/// 删除档案：软删除进回收状态，随后尝试 purge。
#[tauri::command]
pub async fn profiles_delete(state: State<'_, AppState>, id: String) -> CommandResult<ProfileView> {
    Ok(state.delete_profile(&id).await?)
}

/// 代理分页列表；`kind` 过滤在仓储分页之上完成，凭据只回显字段名。
#[tauri::command]
pub async fn proxies_list(
    state: State<'_, AppState>,
    limit: Option<u32>,
    cursor: Option<String>,
    kind: Option<String>,
) -> CommandResult<ProxyPage> {
    let kind = kind.as_deref().map(ProxyKind::parse).transpose()?;
    Ok(state.list_proxies(limit, cursor, kind).await?)
}

/// 创建代理；凭据只进加密列，返回视图只有 `credentialSet` 与字段名。
#[tauri::command]
pub async fn proxies_create(
    state: State<'_, AppState>,
    input: ProxyInput,
) -> CommandResult<ProxyView> {
    Ok(state.create_proxy(input).await?)
}

/// 读取单个代理。
#[tauri::command]
pub async fn proxies_get(state: State<'_, AppState>, id: String) -> CommandResult<ProxyView> {
    Ok(state.get_proxy(&id).await?)
}

/// 更新代理；给出的 `credentials` 整体替换凭据集合，从不读回旧值。
#[tauri::command]
pub async fn proxies_update(
    state: State<'_, AppState>,
    id: String,
    patch: ProxyPatch,
) -> CommandResult<ProxyView> {
    Ok(state.update_proxy(&id, patch).await?)
}

/// 删除代理；仍被档案引用时返回 `RESOURCE_IN_USE`。
#[tauri::command]
pub async fn proxies_delete(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    Ok(state.delete_proxy(&id).await?)
}

/// 导入单条分享链接：只解析出草稿，不联网、不启动、不写库（`UI-011`）。
#[tauri::command]
pub async fn proxies_import_link(
    state: State<'_, AppState>,
    link: String,
) -> CommandResult<ProxyDraftResponse> {
    Ok(state.import_proxy_link(&link).await?)
}

/// 通过共享引擎检查代理；节点失败也返回 `ProxyCheck`（`ok=false`），不 panic。
#[tauri::command]
pub async fn proxies_check(state: State<'_, AppState>, id: String) -> CommandResult<ProxyCheck> {
    Ok(state.check_proxy(&id).await?)
}

/// 导出档案：带 schema 版本的 JSON；明文或口令加密（`format=plain|encrypted`）。
///
/// `ids` 缺省或为空时导出全部未删除档案。加密口令只存在于本次调用内存中。
#[tauri::command]
pub async fn profiles_export(
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
    format: Option<String>,
    passphrase: Option<String>,
) -> CommandResult<mien_core::storage::profile::export::Envelope> {
    let format = match format.as_deref() {
        None | Some("plain") => Format::Plain,
        Some("encrypted") => Format::Encrypted,
        Some(other) => {
            return Err(CommandError::from(CoreError::validation(
                ErrorCode::ValidationFailed,
                format!("format must be plain or encrypted, got `{other}`"),
            )));
        }
    };
    let passphrase = passphrase.map(Passphrase::new);
    Ok(state
        .export_profiles(ids.unwrap_or_default(), format, passphrase)
        .await?)
}

/// 导入档案：接受 `profiles_export` 的产物；冲突项分配新 ID，同名档案不被覆盖。
#[tauri::command]
pub async fn profiles_import(
    state: State<'_, AppState>,
    payload: serde_json::Value,
    passphrase: Option<String>,
    conflict_strategy: Option<String>,
) -> CommandResult<ImportResultView> {
    Ok(state
        .import_profiles(payload, passphrase.map(Passphrase::new), conflict_strategy)
        .await?)
}
