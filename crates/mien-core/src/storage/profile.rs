//! 档案导出关系读取与整批导入事务（`REQ-PROFILE-009`/`REQ-PROFILE-010`）。
//!
//! 导出只需要分组名、标签名与颜色：分组/标签是全局共享资源，导入按名称匹配。
//!
//! 导入在**单个事务**内写代理行、档案行、分组、标签与 `profile_tags`。目录创建前先把
//! 本请求的新目录清单写入 `<data-root>/runtimes/imports/<request-id>.json`（0600，
//! 只含 ULID 与相对路径，不含配置、口令或凭据）；失败先回滚全部行，再只删除清单内、
//! 且不对应任何已提交档案行的目录。清理失败返回
//! [`CoreError::ProfileImportCleanupFailed`] 并保留清单，绝不重建已回滚的档案行。

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, Sqlite, Transaction};

/// 让只读连接池的调用方（宿主层）不必自己依赖 sqlx 的版本。
pub use sqlx::SqlitePool;

use super::map_sqlx_error;
use crate::domain::profile::{Profile, ProfileId, ProfileMode, ProfileStatus};
use crate::error::{CoreError, ErrorCode};
use crate::fingerprint::spec::FingerprintSpec;
use crate::ports::proxy::{ProxyId, ProxyKind};
use crate::secrets::MasterKey;
use crate::storage::sqlite::{create_profile_dirs, validate_relative_path};

/// 导入清单目录，位于数据根下。
const IMPORT_MANIFEST_DIR: &str = "runtimes/imports";

/// 导出时携带的分组：名称与排序。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedGroup {
    pub name: String,
    pub sort_order: i64,
}

/// 导出时携带的标签：名称与可选颜色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedTag {
    pub name: String,
    pub color: Option<String>,
}

/// 一个档案的分组与标签关系。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileRelations {
    pub group: Option<ExportedGroup>,
    pub tags: Vec<ExportedTag>,
}

/// 读取档案的分组与标签；不存在的关系返回空集合。
///
/// # Errors
/// 存储不可读。
pub async fn relations(pool: &SqlitePool, profile_id: &str) -> Result<ProfileRelations, CoreError> {
    let group = sqlx::query(
        "SELECT g.name, g.sort_order FROM profiles p JOIN groups g ON g.id = p.group_id WHERE p.id = ?1",
    )
    .bind(profile_id)
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx_error)?
    .map(|row| ExportedGroup {
        name: row.get("name"),
        sort_order: row.get("sort_order"),
    });
    let tags = sqlx::query(
        "SELECT t.name, t.color FROM tags t JOIN profile_tags pt ON pt.tag_id = t.id \
         WHERE pt.profile_id = ?1 ORDER BY t.name",
    )
    .bind(profile_id)
    .fetch_all(pool)
    .await
    .map_err(map_sqlx_error)?
    .into_iter()
    .map(|row| ExportedTag {
        name: row.get("name"),
        color: row.get("color"),
    })
    .collect();
    Ok(ProfileRelations { group, tags })
}

/// 档案的稳定导出身份：导入来源优先，其次自身 `id`。
///
/// 导入档案再导出时必须沿用最初的 `source_profile_id`，否则「同一来源」会在
/// 多跳导入后退化成不同标识。
///
/// # Errors
/// 存储不可读。
pub async fn source_identity(
    pool: &SqlitePool,
    profile_id: &str,
) -> Result<Option<String>, CoreError> {
    let row = sqlx::query("SELECT id, import_source_id FROM profiles WHERE id = ?1")
        .bind(profile_id)
        .fetch_optional(pool)
        .await
        .map_err(map_sqlx_error)?;
    Ok(row.map(|row| {
        row.get::<Option<String>, _>("import_source_id")
            .unwrap_or_else(|| row.get("id"))
    }))
}

/// 导出项 `source_profile_id` 在目标库中冲突的来源集合。
///
/// 冲突判据与 `REQ-PROFILE-009` 一致：命中现有 `profiles.import_source_id`
/// 或现有 `profiles.id`。
///
/// # Errors
/// 存储不可读。
pub async fn find_import_conflicts(
    pool: &SqlitePool,
    source_ids: &[String],
) -> Result<BTreeSet<String>, CoreError> {
    let mut conflicts = BTreeSet::new();
    for source_id in source_ids {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM profiles WHERE id = ?1 OR import_source_id = ?1 LIMIT 1",
        )
        .bind(source_id)
        .fetch_optional(pool)
        .await
        .map_err(map_sqlx_error)?;
        if exists.is_some() {
            conflicts.insert(source_id.clone());
        }
    }
    Ok(conflicts)
}

/// 冲突策略（`ProfileImportInput.conflict_strategy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictStrategy {
    /// 为冲突项分配新 ULID 并保留来源标识。
    NewId,
    /// 任何冲突都在写入前拒绝。
    Abort,
}

/// 导入时重建的代理非秘密配置。
#[derive(Debug, Clone)]
pub struct ImportProxy {
    pub kind: ProxyKind,
    pub server: String,
    pub port: u16,
    pub options: BTreeMap<String, Value>,
}

/// 导入时按名称匹配/创建的标签。
#[derive(Debug, Clone)]
pub struct ImportTag {
    pub name: String,
    pub color: Option<String>,
}

/// 一个待导入档案的领域输入；字段已在传输层按导出 schema 校验。
#[derive(Debug, Clone)]
pub struct ImportProfile {
    pub source_profile_id: String,
    pub name: String,
    pub group: Option<String>,
    pub group_sort_order: i64,
    pub tags: Vec<ImportTag>,
    pub notes: Option<String>,
    pub kernel_version: String,
    pub fingerprint: FingerprintSpec,
    pub mode: ProfileMode,
    pub automation_api: bool,
    pub start_url: Option<String>,
    pub proxy: Option<ImportProxy>,
}

/// 一个已提交的导入结果：档案行、匹配到的分组与标签名。
///
/// 返回关系列避免提交后再查询一次：提交后的读取失败不得把「已导入」变成
/// 「部分结果」的 500。
#[derive(Debug, Clone)]
pub struct ImportedProfile {
    pub profile: Profile,
    pub group_id: Option<String>,
    pub tags: Vec<String>,
}

/// 一批导入请求。
pub struct ImportBatch<'a> {
    pub request_id: &'a str,
    pub data_root: &'a Path,
    pub master_key: Option<&'a MasterKey>,
    pub strategy: ConflictStrategy,
    pub profiles: Vec<ImportProfile>,
}

/// 请求目录清单；只记录本请求新建的目录。
#[derive(Debug, Serialize, Deserialize)]
struct ImportManifest {
    request_id: String,
    created_at: String,
    directories: Vec<String>,
}

/// 在单个事务内导入全部档案。
///
/// 成功返回按输入顺序排列的档案。任何失败都先回滚全部行，再清理本请求的新目录；
/// 清理失败返回 [`CoreError::ProfileImportCleanupFailed`]，此时行已回滚、清单仍保留。
///
/// # Errors
/// 冲突（`Abort`）、存储失败或目录清理失败。
pub async fn insert_batch(
    pool: &SqlitePool,
    batch: ImportBatch<'_>,
) -> Result<Vec<ImportedProfile>, CoreError> {
    if batch.profiles.is_empty() {
        return Err(CoreError::validation(
            ErrorCode::ValidationFailed,
            "an import must contain at least one profile",
        ));
    }
    // 代理行需要主密钥加密 options；缺密钥时在任何写入或建目录之前失败。
    if batch.master_key.is_none() && batch.profiles.iter().any(|profile| profile.proxy.is_some()) {
        return Err(CoreError::Storage);
    }
    let mut transaction = pool.begin().await.map_err(map_sqlx_error)?;

    // 冲突判定必须在任何写入之前（`abort` 不产生档案、目录、分组或标签）。
    for profile in &batch.profiles {
        if batch.strategy == ConflictStrategy::Abort
            && profile_conflicts(&mut transaction, &profile.source_profile_id).await?
        {
            let _ = transaction.rollback().await;
            return Err(CoreError::ProfileImportConflict);
        }
    }

    let ids: Vec<ProfileId> = batch.profiles.iter().map(|_| ProfileId::new()).collect();
    let mut manifest = ImportManifest {
        request_id: batch.request_id.to_owned(),
        created_at: crate::storage::now_utc(),
        directories: Vec::new(),
    };
    if let Err(error) = write_manifest_and_dirs(batch.data_root, &mut manifest, &ids) {
        let _ = transaction.rollback().await;
        return Err(cleanup_or(error, pool, batch.data_root, &manifest).await);
    }

    match write_rows(&mut transaction, &batch, &ids).await {
        Ok(inserted) => match transaction.commit().await {
            Ok(()) => {
                // 已提交的目录不再需要清理清单；删除失败也不影响正确性：清理会先
                // 按档案行判定，已提交档案的目录永不被删除。
                let _ = std::fs::remove_file(manifest_path(batch.data_root, &manifest.request_id));
                Ok(inserted)
            }
            Err(error) => {
                let error = map_sqlx_error(error);
                Err(cleanup_or(error, pool, batch.data_root, &manifest).await)
            }
        },
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(cleanup_or(error, pool, batch.data_root, &manifest).await)
        }
    }
}

/// 回滚后清理本请求目录；清理失败时以 `PROFILE_IMPORT_CLEANUP_FAILED` 取代原错误。
async fn cleanup_or(
    error: CoreError,
    pool: &SqlitePool,
    data_root: &Path,
    manifest: &ImportManifest,
) -> CoreError {
    if cleanup_import(pool, data_root, manifest).await {
        error
    } else {
        CoreError::ProfileImportCleanupFailed
    }
}

async fn profile_conflicts(
    transaction: &mut Transaction<'_, Sqlite>,
    source_profile_id: &str,
) -> Result<bool, CoreError> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM profiles WHERE id = ?1 OR import_source_id = ?1 LIMIT 1")
            .bind(source_profile_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(map_sqlx_error)?;
    Ok(exists.is_some())
}

async fn write_rows(
    transaction: &mut Transaction<'_, Sqlite>,
    batch: &ImportBatch<'_>,
    ids: &[ProfileId],
) -> Result<Vec<ImportedProfile>, CoreError> {
    let mut inserted = Vec::with_capacity(batch.profiles.len());
    for (input, id) in batch.profiles.iter().zip(ids) {
        let group_id = match &input.group {
            Some(name) => Some(ensure_group(transaction, name, input.group_sort_order).await?),
            None => None,
        };
        let proxy_id = match &input.proxy {
            Some(proxy) => {
                let key = batch.master_key.expect("checked before the transaction");
                let proxy_id = ProxyId::new();
                let redacted = super::proxy::RedactedProxy {
                    name: proxy_name(&input.name),
                    kind: proxy.kind,
                    server: proxy.server.clone(),
                    port: proxy.port,
                    options: proxy.options.clone(),
                };
                super::proxy::insert_redacted(transaction, key, &proxy_id, &redacted).await?;
                Some(proxy_id.0)
            }
            None => None,
        };

        let fingerprint_json =
            serde_json::to_string(&input.fingerprint).map_err(|_| CoreError::Storage)?;
        let now = crate::storage::now_utc();
        sqlx::query(
            "INSERT INTO profiles \
             (id,name,group_id,notes,fingerprint_json,fingerprint_schema,kernel_version,proxy_id,\
              import_source_id,mode,status,start_url,automation_api,created_at,updated_at) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'active',?11,?12,?13,?13)",
        )
        .bind(&id.0)
        .bind(&input.name)
        .bind(&group_id)
        .bind(&input.notes)
        .bind(fingerprint_json)
        .bind(i64::from(input.fingerprint.schema_version))
        .bind(&input.kernel_version)
        .bind(&proxy_id)
        .bind(&input.source_profile_id)
        .bind(input.mode.as_str())
        .bind(&input.start_url)
        .bind(i64::from(input.automation_api))
        .bind(&now)
        .execute(&mut **transaction)
        .await
        .map_err(map_sqlx_error)?;

        for tag in &input.tags {
            let tag_id = ensure_tag(transaction, &tag.name, tag.color.as_deref()).await?;
            sqlx::query("INSERT OR IGNORE INTO profile_tags (profile_id, tag_id) VALUES (?1, ?2)")
                .bind(&id.0)
                .bind(tag_id)
                .execute(&mut **transaction)
                .await
                .map_err(map_sqlx_error)?;
        }

        inserted.push(ImportedProfile {
            group_id: group_id.clone(),
            tags: input.tags.iter().map(|tag| tag.name.clone()).collect(),
            profile: Profile {
                id: id.clone(),
                name: input.name.clone(),
                status: ProfileStatus::Active,
                fingerprint: input.fingerprint.clone(),
                start_url: input.start_url.clone(),
                notes: input.notes.clone(),
                kernel_version: input.kernel_version.clone(),
                mode: input.mode,
                automation_api: input.automation_api,
                proxy_id,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
                deleted_at: None,
                deletion_error: None,
            },
        });
    }
    Ok(inserted)
}

/// 分组按名称匹配；缺失时用导出声明的 `sort_order` 新建。
async fn ensure_group(
    transaction: &mut Transaction<'_, Sqlite>,
    name: &str,
    sort_order: i64,
) -> Result<String, CoreError> {
    if let Some(id) = sqlx::query_scalar::<_, String>("SELECT id FROM groups WHERE name = ?1")
        .bind(name)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(map_sqlx_error)?
    {
        return Ok(id);
    }
    let id = ProfileId::new().0;
    let now = crate::storage::now_utc();
    sqlx::query(
        "INSERT INTO groups (id,name,sort_order,created_at,updated_at) VALUES (?1,?2,?3,?4,?4)",
    )
    .bind(&id)
    .bind(name)
    .bind(sort_order)
    .bind(&now)
    .execute(&mut **transaction)
    .await
    .map_err(map_sqlx_error)?;
    Ok(id)
}

/// 标签按名称匹配；缺失时用导出声明的颜色新建。
async fn ensure_tag(
    transaction: &mut Transaction<'_, Sqlite>,
    name: &str,
    color: Option<&str>,
) -> Result<String, CoreError> {
    if let Some(id) = sqlx::query_scalar::<_, String>("SELECT id FROM tags WHERE name = ?1")
        .bind(name)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(map_sqlx_error)?
    {
        return Ok(id);
    }
    let id = ProfileId::new().0;
    let now = crate::storage::now_utc();
    sqlx::query("INSERT INTO tags (id,name,color,created_at) VALUES (?1,?2,?3,?4)")
        .bind(&id)
        .bind(name)
        .bind(color)
        .bind(&now)
        .execute(&mut **transaction)
        .await
        .map_err(map_sqlx_error)?;
    Ok(id)
}

fn proxy_name(profile_name: &str) -> String {
    let name = format!("{profile_name} (imported proxy)");
    if name.chars().count() > 120 {
        name.chars().take(120).collect()
    } else {
        name
    }
}

/// 先落一条空清单（0600），再逐个创建目录；每成功创建一个就原子重写清单。
///
/// 清单必须先于目录存在（`REQ-PROFILE-009`），而清单只登记**确实由本请求创建**的
/// 目录：进程在创建与登记之间崩溃只会漏记（目录泄漏，安全方向），绝不会把别人的
/// 目录写进清单后被清理。清单目录本身为 0700。
fn write_manifest_and_dirs(
    data_root: &Path,
    manifest: &mut ImportManifest,
    ids: &[ProfileId],
) -> Result<(), CoreError> {
    create_private_dir(&data_root.join(IMPORT_MANIFEST_DIR))?;
    write_manifest(data_root, manifest)?;
    for id in ids {
        // 先登记再创建（`REQ-PROFILE-009` 的清单先于目录），ID 是刚生成的 ULID，
        // 不可能属于现有档案。创建失败时撤回该条登记，清理因此不会碰到我们没建成
        // 的路径（例如被外部预先占用的同名目录）。
        let relative = format!("profiles/{}", id.0);
        manifest.directories.push(relative.clone());
        write_manifest(data_root, manifest)?;
        let directory = validate_relative_path(data_root, Path::new(&relative))?;
        if let Err(error) = create_profile_dirs(&directory) {
            manifest.directories.pop();
            write_manifest(data_root, manifest)?;
            return Err(error);
        }
    }
    Ok(())
}

/// 原子重写清单：同目录临时文件 + `rename`，权限 0600。
fn write_manifest(data_root: &Path, manifest: &ImportManifest) -> Result<(), CoreError> {
    let path = manifest_path(data_root, &manifest.request_id);
    let temporary = path.with_extension("json.tmp");
    let body = serde_json::to_vec(manifest).map_err(|_| CoreError::Storage)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(|_| CoreError::Storage)?;
    file.write_all(&body).map_err(|_| CoreError::Storage)?;
    file.sync_all().map_err(|_| CoreError::Storage)?;
    drop(file);
    std::fs::rename(&temporary, &path).map_err(|_| CoreError::Storage)
}

/// 启动对账：清理崩溃遗留的导入清单与它们登记的、仍无档案行的目录。
///
/// 只看一分钟以前的清单：更新的清单可能属于正在进行的导入。每条目录先查
/// `profiles.id`，已提交档案的目录永不删除；删除前规范化路径并拒绝符号链接。
/// 返回被清理的清单数。
///
/// # Errors
/// 存储不可读。
pub async fn reconcile_imports(pool: &SqlitePool, data_root: &Path) -> Result<usize, CoreError> {
    let directory = data_root.join(IMPORT_MANIFEST_DIR);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Ok(0);
    };
    let mut reconciled = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        match path.extension().and_then(|extension| extension.to_str()) {
            // 原子重写留下的临时文件：内容不完整且没有目录所有权。
            Some("tmp") => {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            Some("json") => {}
            _ => continue,
        }
        let fresh = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(60));
        if fresh {
            continue;
        }
        let Ok(body) = std::fs::read(&path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_slice::<ImportManifest>(&body) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        if cleanup_import(pool, data_root, &manifest).await {
            reconciled += 1;
        }
    }
    Ok(reconciled)
}

fn manifest_path(data_root: &Path, request_id: &str) -> PathBuf {
    data_root
        .join(IMPORT_MANIFEST_DIR)
        .join(format!("{request_id}.json"))
}

fn create_private_dir(path: &Path) -> Result<(), CoreError> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|_| CoreError::Storage)
}

/// 只删除清单内、且不对应已提交档案行的目录；全部成功才移除清单。
async fn cleanup_import(pool: &SqlitePool, data_root: &Path, manifest: &ImportManifest) -> bool {
    let mut failed = false;
    for relative in &manifest.directories {
        let profile_id = relative.strip_prefix("profiles/").unwrap_or_default();
        let committed = sqlx::query_scalar::<_, i64>("SELECT 1 FROM profiles WHERE id = ?1")
            .bind(profile_id)
            .fetch_optional(pool)
            .await;
        match committed {
            Ok(Some(_)) => continue,
            Ok(None) => {}
            Err(_) => {
                failed = true;
                continue;
            }
        }
        let Ok(path) = validate_relative_path(data_root, Path::new(relative)) else {
            failed = true;
            continue;
        };
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => failed = true,
            Ok(metadata) if metadata.is_dir() => {
                if std::fs::remove_dir_all(&path).is_err() {
                    failed = true;
                }
            }
            Ok(_) => failed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => failed = true,
        }
    }
    if !failed {
        let _ = std::fs::remove_file(manifest_path(data_root, &manifest.request_id));
        true
    } else {
        false
    }
}

/// 写入档案的分组与标签。`group_id` 为 `None` 时清空分组；标签整体替换。
///
/// 宿主层（Tauri IPC）与 HTTP 服务层都要落这两类关系，SQL 留在 core 里，
/// 两边不会各写一份、各有各的语义。
///
/// # Errors
///
/// 事务失败时返回 `CoreError::Storage`，调用方负责回滚档案本身。
pub async fn write_relations(
    pool: &SqlitePool,
    profile_id: &str,
    group_id: Option<&str>,
    tags: &[String],
) -> Result<(), CoreError> {
    let mut transaction = pool.begin().await.map_err(map_sqlx_error)?;
    sqlx::query("UPDATE profiles SET group_id=?1 WHERE id=?2")
        .bind(group_id)
        .bind(profile_id)
        .execute(&mut *transaction)
        .await
        .map_err(map_sqlx_error)?;
    sqlx::query("DELETE FROM profile_tags WHERE profile_id=?1")
        .bind(profile_id)
        .execute(&mut *transaction)
        .await
        .map_err(map_sqlx_error)?;
    for tag in tags {
        sqlx::query(
            "INSERT OR IGNORE INTO profile_tags (profile_id, tag_id) \
             SELECT ?1, id FROM tags WHERE name=?2",
        )
        .bind(profile_id)
        .bind(tag)
        .execute(&mut *transaction)
        .await
        .map_err(map_sqlx_error)?;
    }
    transaction.commit().await.map_err(map_sqlx_error)?;
    Ok(())
}

/// 读取档案当前的标签名，用于只改分组时保留标签。
///
/// # Errors
///
/// 查询失败时返回 `CoreError::Storage`。
pub async fn tag_names(pool: &SqlitePool, profile_id: &str) -> Result<Vec<String>, CoreError> {
    let tags: Vec<String> = sqlx::query_scalar(
        "SELECT t.name FROM tags t JOIN profile_tags pt ON pt.tag_id = t.id \
         WHERE pt.profile_id=?1 ORDER BY t.name",
    )
    .bind(profile_id)
    .fetch_all(pool)
    .await
    .map_err(map_sqlx_error)?;
    Ok(tags)
}

/// 读取档案当前的分组 ID；`None` 表示未分组。
///
/// # Errors
///
/// 查询失败时返回 `CoreError::Storage`。
pub async fn group_id(pool: &SqlitePool, profile_id: &str) -> Result<Option<String>, CoreError> {
    let group: Option<Option<String>> =
        sqlx::query_scalar("SELECT group_id FROM profiles WHERE id=?1")
            .bind(profile_id)
            .fetch_optional(pool)
            .await
            .map_err(map_sqlx_error)?;
    Ok(group.flatten())
}

/// 批量读取档案的分组 ID 与标签名，给列表视图用。
///
/// 单独查询会退化成每个档案两次往返；列表页一次要显示几十行，所以这里用
/// 两条带 `IN (...)` 的查询取回全部关系，再在内存里归并。
///
/// # Errors
///
/// 存储不可读时返回 `CoreError::Storage`。
pub async fn relations_for(
    pool: &SqlitePool,
    profile_ids: &[String],
) -> Result<BTreeMap<String, (Option<String>, Vec<String>)>, CoreError> {
    let mut out: BTreeMap<String, (Option<String>, Vec<String>)> = BTreeMap::new();
    if profile_ids.is_empty() {
        return Ok(out);
    }
    let placeholders = vec!["?"; profile_ids.len()].join(",");
    let group_sql = format!("SELECT id, group_id FROM profiles WHERE id IN ({placeholders})");
    let mut group_query = sqlx::query(&group_sql);
    for id in profile_ids {
        group_query = group_query.bind(id);
    }
    for row in group_query.fetch_all(pool).await.map_err(map_sqlx_error)? {
        let id: String = row.get("id");
        let group: Option<String> = row.get("group_id");
        out.entry(id).or_default().0 = group;
    }
    let tag_sql = format!(
        "SELECT pt.profile_id AS profile_id, t.name AS name FROM tags t \
         JOIN profile_tags pt ON pt.tag_id = t.id \
         WHERE pt.profile_id IN ({placeholders}) ORDER BY t.name"
    );
    let mut tag_query = sqlx::query(&tag_sql);
    for id in profile_ids {
        tag_query = tag_query.bind(id);
    }
    for row in tag_query.fetch_all(pool).await.map_err(map_sqlx_error)? {
        let id: String = row.get("profile_id");
        let name: String = row.get("name");
        out.entry(id).or_default().1.push(name);
    }
    Ok(out)
}

/// 更新档案的代理绑定；`None` 表示改回直连。
///
/// # Errors
///
/// 存储不可写时返回 `CoreError::Storage`。
pub async fn set_proxy_id(
    pool: &SqlitePool,
    profile_id: &str,
    proxy_id: Option<&str>,
) -> Result<(), CoreError> {
    sqlx::query("UPDATE profiles SET proxy_id=?1 WHERE id=?2")
        .bind(proxy_id)
        .bind(profile_id)
        .execute(pool)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

/// 档案导出文档、`profile-encrypted-v1` 容器与导入映射。
///
/// 形状以 `docs/contracts/profile-export.schema.json` 与
/// `docs/contracts/openapi.yaml` 的 `ProfileExportEnvelope`/`ProfileImportInput` 为准：
/// 导出先自检再输出，导入先按 schema 校验再写库。加密容器与服务端同格式
/// （Argon2id 派生密钥 + AES-256-GCM，AAD 绑定 envelope 版本），因此两边导出的
/// 文件可以互相导入；KDF 参数、salt、nonce 与密文全部留在不透明字符串内部。
///
/// 口令红线：口令只存在于内存；[`Passphrase`] 不实现 `Serialize`，`Debug` 永远
/// 打印占位符，drop 时零化。
pub mod export {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;

    use aes_gcm::aead::rand_core::RngCore;
    use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};

    /// 与 `secrets::nonce_array` 同义：`GenericArray::from_slice` 在 generic-array
    /// 0.14 里已 deprecated，显式拷贝到定长数组即可，长度由 `NONCE_LEN` 保证。
    fn nonce_array(bytes: &[u8]) -> Nonce<<Aes256Gcm as AeadCore>::NonceSize> {
        let mut array = [0u8; 12];
        array.copy_from_slice(bytes);
        Nonce::from(array)
    }
    use argon2::{Algorithm, Argon2, Params, Version};
    use serde::{Deserialize, Deserializer, Serialize};
    use serde_json::Value;
    use zeroize::Zeroize;

    use super::{ImportProfile, ImportProxy, ImportTag, SqlitePool};
    use crate::domain::profile::{Profile, ProfileId, ProfileMode};
    use crate::error::{CoreError, ErrorCode};
    use crate::fingerprint::json::parse_spec_json;
    use crate::fingerprint::spec::{FingerprintSpec, SCHEMA_VERSION as FINGERPRINT_SCHEMA_VERSION};
    use crate::ports::proxy::{ProxyId, ProxyKind, ProxyRepository};
    use crate::secrets::MasterKey;
    use crate::storage::proxy::SqliteProxyRepository;

    /// 明文文档版本（`schema_version`）。
    pub const DOCUMENT_SCHEMA_VERSION: u32 = 1;
    /// envelope 版本；同时参与 AAD。
    pub const ENVELOPE_VERSION: u32 = 1;
    /// 加密容器前缀；版本号同时出现在前缀与头部。
    pub const CONTAINER_PREFIX: &str = "profile-encrypted-v1";
    /// 单次导入的档案上限。
    pub const MAX_IMPORT_PROFILES: usize = 256;
    /// 导入载荷上限。
    pub const MAX_IMPORT_BYTES: usize = 8 * 1024 * 1024;
    /// 口令长度范围（按字符计），与 `ProfileExportRequest` 一致。
    pub const MIN_PASSPHRASE_LEN: usize = 12;
    pub const MAX_PASSPHRASE_LEN: usize = 1024;

    const CONTAINER_VERSION: u32 = 1;
    const KDF_M_COST: u32 = 19 * 1024;
    const KDF_T_COST: u32 = 2;
    const KDF_P_COST: u32 = 1;
    const KEY_LEN: usize = 32;
    const SALT_LEN: usize = 16;
    const NONCE_LEN: usize = 12;
    // 外部容器的 KDF 参数上限：贴着本机导出参数设定，拒绝任何 KDF 之前就生效。
    const MAX_M_COST: u32 = 4 * KDF_M_COST;
    const MAX_T_COST: u32 = 4 * KDF_T_COST;
    const MAX_P_COST: u32 = 4 * KDF_P_COST;

    const MAX_NAME: usize = 120;
    const MAX_GROUP: usize = 120;
    const MAX_TAG: usize = 64;
    const MAX_TAGS: usize = 32;
    const MAX_NOTES: usize = 4000;
    const MAX_SERVER: usize = 255;
    const MAX_CREDENTIAL_FIELDS: usize = 16;

    /// `format` 取值：明文文档或不透明加密容器。
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Format {
        Plain,
        Encrypted,
    }

    impl Format {
        /// 解析 `plain` / `encrypted`；未知取值是显式校验失败。
        ///
        /// # Errors
        /// 取值不在 `plain` / `encrypted` 内。
        pub fn parse(value: &str) -> Result<Self, CoreError> {
            match value {
                "plain" => Ok(Self::Plain),
                "encrypted" => Ok(Self::Encrypted),
                other => Err(CoreError::validation(
                    ErrorCode::ValidationFailed,
                    format!("format must be plain or encrypted, got `{other}`"),
                )),
            }
        }
    }

    /// 请求体中的 write-only 口令；`Debug` 只显示占位符，drop 时零化。
    #[derive(Clone)]
    pub struct Passphrase(String);

    impl Passphrase {
        pub fn new(value: impl Into<String>) -> Self {
            Self(value.into())
        }

        pub fn as_str(&self) -> &str {
            &self.0
        }

        /// 契约长度校验（按字符计）。
        pub fn is_valid_length(&self) -> bool {
            let length = self.0.chars().count();
            (MIN_PASSPHRASE_LEN..=MAX_PASSPHRASE_LEN).contains(&length)
        }
    }

    impl<'de> Deserialize<'de> for Passphrase {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            String::deserialize(deserializer).map(Self)
        }
    }

    impl fmt::Debug for Passphrase {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("Passphrase(<redacted>)")
        }
    }

    impl Drop for Passphrase {
        fn drop(&mut self) {
            self.0.zeroize();
        }
    }

    /// 导出信封：`{schema_version, format, exported_at, payload}`。
    #[derive(Debug, Clone, Serialize)]
    pub struct Envelope {
        pub schema_version: u32,
        pub format: Format,
        pub exported_at: String,
        pub payload: Value,
    }

    /// 顶层导出文档。
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ExportDocument {
        pub schema_version: u32,
        pub exported_at: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub groups: Vec<ExportGroup>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub tags: Vec<ExportTag>,
        pub profiles: Vec<ExportProfile>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ExportGroup {
        pub name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub sort_order: Option<i64>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ExportTag {
        pub name: String,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        pub color: Option<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ExportProfile {
        pub source_profile_id: String,
        pub name: String,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        pub group: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub tags: Vec<String>,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        pub notes: Option<String>,
        pub kernel_version: String,
        pub fingerprint: Value,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        pub proxy: Option<ExportProxy>,
        pub runtime: ExportRuntime,
    }

    /// 脱敏代理：只有非秘密 `options` 与凭据字段名，`credentials_removed` 恒为 true。
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ExportProxy {
        pub kind: ProxyKind,
        pub server: String,
        pub port: u16,
        #[serde(default)]
        pub options: BTreeMap<String, Value>,
        pub credential_fields: Vec<String>,
        pub credentials_removed: bool,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct ExportRuntime {
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        pub start_url: Option<String>,
        pub mode: ProfileMode,
        #[serde(default, skip_serializing_if = "is_false")]
        pub automation_api: bool,
    }

    /// 显式 `null` 不是这些字段的合法取值；缺省由 `#[serde(default)]` 处理。
    fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        T::deserialize(deserializer).map(Some)
    }

    fn is_false(value: &bool) -> bool {
        !*value
    }

    /// 载荷校验错误：字段路径 + 原因。只含 schema 字段名与索引。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PayloadError {
        pub field: String,
        pub reason: String,
    }

    impl PayloadError {
        fn new(field: impl Into<String>, reason: impl Into<String>) -> Self {
            Self {
                field: field.into(),
                reason: reason.into(),
            }
        }

        /// 人类可读定位文本；`field` 为空时只给原因。
        pub fn message(&self) -> String {
            if self.field.is_empty() {
                self.reason.clone()
            } else {
                format!("{} {}", self.field, self.reason)
            }
        }
    }

    /// 反序列化并按 schema 校验；返回全部错误。
    ///
    /// # Errors
    /// 未知字段、缺失必需字段、`null` 或 pattern/range 不符时给出字段级错误。
    pub fn parse_document(value: &Value) -> Result<ExportDocument, Vec<PayloadError>> {
        let document: ExportDocument = match serde_json::from_value(value.clone()) {
            Ok(document) => document,
            Err(error) => {
                return Err(vec![PayloadError::new(String::new(), describe(error))]);
            }
        };
        let errors = validate_document(&document);
        if errors.is_empty() {
            Ok(document)
        } else {
            Err(errors)
        }
    }

    fn describe(error: serde_json::Error) -> String {
        // serde 的分类足够定位；不回显字段值，避免把载荷内容带进错误。
        let text = error.to_string();
        if text.contains("unknown field") {
            "contains an unknown field".to_owned()
        } else if text.contains("missing field") {
            "is missing a required field".to_owned()
        } else if text.contains("invalid type") {
            "has a field with an invalid type".to_owned()
        } else {
            "is not a valid profile export document".to_owned()
        }
    }

    fn validate_document(document: &ExportDocument) -> Vec<PayloadError> {
        let mut errors = Vec::new();
        if document.schema_version != DOCUMENT_SCHEMA_VERSION {
            errors.push(PayloadError::new("schema_version", "must be 1"));
        }
        if !is_exported_at(&document.exported_at) {
            errors.push(PayloadError::new(
                "exported_at",
                "must look like 2026-01-15T12:00:00Z",
            ));
        }
        if document.profiles.is_empty() {
            errors.push(PayloadError::new(
                "profiles",
                "must contain at least one profile",
            ));
        }
        let mut group_names = BTreeSet::new();
        for (index, group) in document.groups.iter().enumerate() {
            let field = format!("groups[{index}]");
            if !valid_text(&group.name, 1, MAX_GROUP) {
                errors.push(PayloadError::new(
                    format!("{field}.name"),
                    "must be 1-120 characters",
                ));
            }
            if group.sort_order.is_some_and(|order| order < 0) {
                errors.push(PayloadError::new(
                    format!("{field}.sort_order"),
                    "must be zero or greater",
                ));
            }
            if !group_names.insert(group.name.as_str()) {
                errors.push(PayloadError::new("groups", "contains duplicate names"));
                break;
            }
        }
        let mut tag_names = BTreeSet::new();
        for (index, tag) in document.tags.iter().enumerate() {
            let field = format!("tags[{index}]");
            if !valid_text(&tag.name, 1, MAX_TAG) {
                errors.push(PayloadError::new(
                    format!("{field}.name"),
                    "must be 1-64 characters",
                ));
            }
            if tag.color.as_deref().is_some_and(|color| !is_color(color)) {
                errors.push(PayloadError::new(
                    format!("{field}.color"),
                    "must be #RRGGBB",
                ));
            }
            if !tag_names.insert(tag.name.as_str()) {
                errors.push(PayloadError::new("tags", "contains duplicate names"));
                break;
            }
        }
        for (index, profile) in document.profiles.iter().enumerate() {
            validate_profile(profile, &format!("profiles[{index}]"), &mut errors);
        }
        errors
    }

    fn validate_profile(profile: &ExportProfile, field: &str, errors: &mut Vec<PayloadError>) {
        if !ProfileId::from_string(profile.source_profile_id.clone()).is_valid() {
            errors.push(PayloadError::new(
                format!("{field}.source_profile_id"),
                "must be a 26-character Crockford Base32 identifier",
            ));
        }
        if !valid_text(&profile.name, 1, MAX_NAME) {
            errors.push(PayloadError::new(
                format!("{field}.name"),
                "must be 1-120 characters",
            ));
        }
        if profile
            .group
            .as_deref()
            .is_some_and(|group| group.chars().count() > MAX_GROUP)
        {
            errors.push(PayloadError::new(
                format!("{field}.group"),
                "must be at most 120 characters",
            ));
        }
        if profile.tags.len() > MAX_TAGS {
            errors.push(PayloadError::new(
                format!("{field}.tags"),
                "must contain at most 32 tags",
            ));
        }
        let mut seen = BTreeSet::new();
        for tag in &profile.tags {
            if tag.is_empty() || tag.chars().count() > MAX_TAG {
                errors.push(PayloadError::new(
                    format!("{field}.tags"),
                    "each tag must be 1-64 characters",
                ));
                break;
            }
            if !seen.insert(tag.as_str()) {
                errors.push(PayloadError::new(
                    format!("{field}.tags"),
                    "must not contain duplicates",
                ));
                break;
            }
        }
        if profile
            .notes
            .as_deref()
            .is_some_and(|notes| notes.chars().count() > MAX_NOTES)
        {
            errors.push(PayloadError::new(
                format!("{field}.notes"),
                "must be at most 4000 characters",
            ));
        }
        if !is_kernel_version(&profile.kernel_version) {
            errors.push(PayloadError::new(
                format!("{field}.kernel_version"),
                "must be a four-part dotted version such as 148.0.7778.215",
            ));
        }
        if let Err(reason) = parse_fingerprint(&profile.fingerprint) {
            errors.push(PayloadError::new(format!("{field}.fingerprint"), reason));
        }
        if let Some(proxy) = &profile.proxy {
            validate_proxy(proxy, &format!("{field}.proxy"), errors);
        }
        if profile.runtime.start_url.as_deref().is_some_and(|url| {
            !(url.starts_with("https://")
                || url.starts_with("http://")
                || url.starts_with("about:"))
        }) {
            errors.push(PayloadError::new(
                format!("{field}.runtime.start_url"),
                "must start with https://, http:// or about:",
            ));
        }
    }

    fn validate_proxy(proxy: &ExportProxy, field: &str, errors: &mut Vec<PayloadError>) {
        if !valid_text(&proxy.server, 1, MAX_SERVER) || !is_proxy_server(&proxy.server) {
            errors.push(PayloadError::new(
                format!("{field}.server"),
                "must be a host or IP without userinfo, path, query or spaces",
            ));
        }
        if proxy.port == 0 {
            errors.push(PayloadError::new(
                format!("{field}.port"),
                "must be between 1 and 65535",
            ));
        }
        for (name, value) in &proxy.options {
            if is_secret_key(name) {
                errors.push(PayloadError::new(
                    format!("{field}.options.{name}"),
                    "must not be a secret-bearing option",
                ));
            }
            if !valid_option_value(value) {
                errors.push(PayloadError::new(
                    format!("{field}.options.{name}"),
                    "must be a string, number, boolean, null, array or object",
                ));
            }
        }
        if proxy.credential_fields.len() > MAX_CREDENTIAL_FIELDS {
            errors.push(PayloadError::new(
                format!("{field}.credential_fields"),
                "must list at most 16 fields",
            ));
        }
        let mut seen = BTreeSet::new();
        for name in &proxy.credential_fields {
            if !is_credential_field_name(name) {
                errors.push(PayloadError::new(
                    format!("{field}.credential_fields"),
                    "each name must match ^[a-z][a-z0-9_]{0,63}$",
                ));
                break;
            }
            if !seen.insert(name.as_str()) {
                errors.push(PayloadError::new(
                    format!("{field}.credential_fields"),
                    "must not contain duplicates",
                ));
                break;
            }
        }
        if !proxy.credentials_removed {
            errors.push(PayloadError::new(
                format!("{field}.credentials_removed"),
                "must be true",
            ));
        }
    }

    /// 指纹必须是 schema 合法的完整规格。
    ///
    /// # Errors
    /// 缺字段、未知字段、类型或枚举/范围不符时返回原因文本。
    pub fn parse_fingerprint(value: &Value) -> Result<FingerprintSpec, String> {
        let object = value.as_object().ok_or("must be a JSON object")?;
        // schema 里 `spoof` 是对象，不是 nullable；`Option` 只表达「缺省」。
        if object.get("spoof").is_some_and(|spoof| !spoof.is_object()) {
            return Err("spoof must be an object when present".to_owned());
        }
        let spec = parse_spec_json(&value.to_string())
            .map_err(|_| "is not a valid fingerprint spec".to_owned())?;
        if spec.schema_version != FINGERPRINT_SCHEMA_VERSION {
            return Err("schema_version must be 1".to_owned());
        }
        if spec.seed == 0 {
            return Err("seed must be non-zero".to_owned());
        }
        if !matches!(spec.brand.as_str(), "Chrome" | "Edge" | "Opera" | "Vivaldi") {
            return Err("brand must be Chrome, Edge, Opera or Vivaldi".to_owned());
        }
        if !is_dotted_version(&spec.platform_version) || !is_dotted_version(&spec.brand_version) {
            return Err("platform_version and brand_version must be dotted versions".to_owned());
        }
        if !(1..=256).contains(&spec.hardware_concurrency) {
            return Err("hardware_concurrency must be between 1 and 256".to_owned());
        }
        if spec.languages.is_empty() || !spec.languages.iter().all(|value| is_language(value)) {
            return Err("languages must contain language tags such as en-US".to_owned());
        }
        if spec.languages.iter().collect::<BTreeSet<_>>().len() != spec.languages.len() {
            return Err("languages must not contain duplicates".to_owned());
        }
        if !is_timezone(&spec.timezone) {
            return Err("timezone must contain only letters, digits, _ + - /".to_owned());
        }
        if !(320..=7680).contains(&spec.window.width) || !(240..=4320).contains(&spec.window.height)
        {
            return Err("window dimensions are outside the allowed range".to_owned());
        }
        // schema 的分类开关是 boolean：`null` 既不是「缺省」也不合法。
        if let Some(spoof) = object.get("spoof").and_then(Value::as_object) {
            for (category, value) in spoof {
                if !matches!(
                    category.as_str(),
                    "font" | "audio" | "canvas" | "clientrects" | "gpu"
                ) || !value.is_boolean()
                {
                    return Err(
                        "spoof categories must be booleans named font/audio/canvas/clientrects/gpu"
                            .to_owned(),
                    );
                }
            }
        }
        if spec.network.doh_mode != "disabled" || spec.network.ipv6_mode != "block" {
            return Err("network must disable DoH and block IPv6".to_owned());
        }
        Ok(spec)
    }

    /// 序列化指纹为 schema 形状；`spoof` 缺省时整键省略（schema 不接受 `null`）。
    ///
    /// # Errors
    /// 序列化失败或自检不通过。
    pub fn fingerprint_value(spec: &FingerprintSpec) -> Result<Value, CoreError> {
        let mut value = serde_json::to_value(spec).map_err(|_| CoreError::Storage)?;
        if let Some(object) = value.as_object_mut() {
            match object.get_mut("spoof") {
                Some(Value::Object(categories)) => {
                    categories.retain(|_, item| !item.is_null());
                    if categories.is_empty() {
                        object.remove("spoof");
                    }
                }
                Some(Value::Null) => {
                    object.remove("spoof");
                }
                _ => {}
            }
        }
        parse_fingerprint(&value)
            .map_err(|reason| CoreError::validation(ErrorCode::FingerprintInvalid, reason))?;
        Ok(value)
    }

    /// 构造 envelope：明文载荷是文档本身，加密载荷是 `profile-encrypted-v1` 字符串。
    ///
    /// # Errors
    /// 口令与格式不匹配、口令长度非法或加密失败。
    pub fn envelope(
        document: &ExportDocument,
        format: Format,
        passphrase: Option<&Passphrase>,
    ) -> Result<Envelope, CoreError> {
        let payload = match (format, passphrase) {
            (Format::Plain, None) => {
                serde_json::to_value(document).map_err(|_| CoreError::Storage)?
            }
            (Format::Plain, Some(_)) => {
                return Err(CoreError::validation(
                    ErrorCode::ValidationFailed,
                    "passphrase must be omitted when format=plain",
                ));
            }
            (Format::Encrypted, None) => {
                return Err(CoreError::validation(
                    ErrorCode::ValidationFailed,
                    "passphrase is required when format=encrypted",
                ));
            }
            (Format::Encrypted, Some(passphrase)) => {
                let plaintext = serde_json::to_vec(document).map_err(|_| CoreError::Storage)?;
                Value::String(seal(passphrase, &plaintext)?)
            }
        };
        Ok(Envelope {
            schema_version: ENVELOPE_VERSION,
            format,
            exported_at: document.exported_at.clone(),
            payload,
        })
    }

    /// 读取导入载荷：接受 envelope（导出文件）、明文文档或加密容器字符串。
    ///
    /// # Errors
    /// 载荷超限、口令与格式不匹配、容器损坏、口令错误或文档不符合 schema。
    pub fn decode(
        payload: &Value,
        passphrase: Option<&Passphrase>,
    ) -> Result<ExportDocument, CoreError> {
        let size = serde_json::to_vec(payload)
            .map_err(|_| CoreError::Storage)?
            .len();
        if size > MAX_IMPORT_BYTES {
            return Err(CoreError::validation(
                ErrorCode::ValidationFailed,
                format!("payload must be at most {MAX_IMPORT_BYTES} bytes"),
            ));
        }
        if let Some(text) = payload.as_str() {
            return decode_encrypted(text, passphrase);
        }
        let object = payload.as_object().ok_or_else(|| {
            CoreError::validation(
                ErrorCode::ValidationFailed,
                "payload must be a profile export document or an envelope",
            )
        })?;
        // envelope 形状：`{schema_version, format, exported_at, payload}`。
        if object.contains_key("format") && object.contains_key("payload") {
            if object.get("schema_version").and_then(Value::as_u64)
                != Some(u64::from(ENVELOPE_VERSION))
            {
                return Err(CoreError::validation(
                    ErrorCode::ValidationFailed,
                    "envelope schema_version must be 1",
                ));
            }
            let format = object
                .get("format")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CoreError::validation(
                        ErrorCode::ValidationFailed,
                        "format must be plain or encrypted",
                    )
                })?;
            let inner = &object["payload"];
            return match Format::parse(format)? {
                Format::Plain => {
                    if passphrase.is_some() {
                        return Err(CoreError::validation(
                            ErrorCode::ValidationFailed,
                            "passphrase must be omitted when format=plain",
                        ));
                    }
                    decode_document(inner)
                }
                Format::Encrypted => {
                    let text = inner.as_str().ok_or_else(|| {
                        CoreError::validation(
                            ErrorCode::ValidationFailed,
                            "payload must be a profile-encrypted-v1 string",
                        )
                    })?;
                    decode_encrypted(text, passphrase)
                }
            };
        }
        if passphrase.is_some() {
            return Err(CoreError::validation(
                ErrorCode::ValidationFailed,
                "passphrase must be omitted when format=plain",
            ));
        }
        decode_document(payload)
    }

    fn decode_encrypted(
        text: &str,
        passphrase: Option<&Passphrase>,
    ) -> Result<ExportDocument, CoreError> {
        let passphrase = passphrase.ok_or_else(|| {
            CoreError::validation(
                ErrorCode::ValidationFailed,
                "passphrase is required when format=encrypted",
            )
        })?;
        let plaintext = open(passphrase, text)?;
        let value: Value = serde_json::from_slice(&plaintext).map_err(|_| {
            CoreError::validation(
                ErrorCode::ValidationFailed,
                "payload is not a profile export document",
            )
        })?;
        decode_document(&value)
    }

    fn decode_document(value: &Value) -> Result<ExportDocument, CoreError> {
        if !value.is_object() {
            return Err(CoreError::validation(
                ErrorCode::ValidationFailed,
                "payload must be a profile export object",
            ));
        }
        parse_document(value).map_err(|errors| {
            let message = errors
                .iter()
                .map(PayloadError::message)
                .collect::<Vec<_>>()
                .join("; ");
            CoreError::validation(ErrorCode::ValidationFailed, format!("payload.{message}"))
        })
    }

    /// 读取一批档案并构造导出文档。
    ///
    /// 代理只导出非秘密配置与凭据字段名；绑定代理但缺少主密钥时失败，
    /// 不把无法证明脱敏的档案写进文件。
    ///
    /// # Errors
    /// 档案不存在、代理行缺失/不可解密或序列化失败。
    pub async fn export_document(
        pool: &SqlitePool,
        master_key: Option<&MasterKey>,
        profiles: &[Profile],
        exported_at: &str,
    ) -> Result<ExportDocument, CoreError> {
        if profiles.is_empty() {
            return Err(CoreError::validation(
                ErrorCode::ValidationFailed,
                "an export must contain at least one profile",
            ));
        }
        let mut groups: BTreeMap<String, i64> = BTreeMap::new();
        let mut tags: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut exported = Vec::with_capacity(profiles.len());
        for profile in profiles {
            let relations = super::relations(pool, &profile.id.0).await?;
            if let Some(group) = &relations.group {
                groups.entry(group.name.clone()).or_insert(group.sort_order);
            }
            for tag in &relations.tags {
                tags.entry(tag.name.clone())
                    .or_insert_with(|| tag.color.clone());
            }
            let source_profile_id = super::source_identity(pool, &profile.id.0)
                .await?
                .unwrap_or_else(|| profile.id.0.clone());
            let proxy = match &profile.proxy_id {
                Some(proxy_id) => Some(export_proxy(pool, master_key, proxy_id).await?),
                None => None,
            };
            exported.push(ExportProfile {
                source_profile_id,
                name: profile.name.clone(),
                group: relations.group.as_ref().map(|group| group.name.clone()),
                tags: relations.tags.iter().map(|tag| tag.name.clone()).collect(),
                notes: profile.notes.clone(),
                kernel_version: profile.kernel_version.clone(),
                fingerprint: fingerprint_value(&profile.fingerprint)?,
                proxy,
                runtime: ExportRuntime {
                    start_url: profile.start_url.clone(),
                    mode: profile.mode,
                    automation_api: profile.automation_api,
                },
            });
        }
        let document = ExportDocument {
            schema_version: DOCUMENT_SCHEMA_VERSION,
            exported_at: exported_at.to_owned(),
            groups: groups
                .into_iter()
                .map(|(name, sort_order)| ExportGroup {
                    name,
                    sort_order: Some(sort_order),
                })
                .collect(),
            tags: tags
                .into_iter()
                .map(|(name, color)| ExportTag { name, color })
                .collect(),
            profiles: exported,
        };
        // 自检：任何超出 schema 的字段都在这里失败，而不是写出坏文件。
        let value = serde_json::to_value(&document).map_err(|_| CoreError::Storage)?;
        parse_document(&value).map_err(|errors| {
            tracing::error!(
                fields = ?errors.iter().map(|error| error.field.as_str()).collect::<Vec<_>>(),
                "export document failed its own schema check"
            );
            CoreError::Storage
        })?;
        Ok(document)
    }

    async fn export_proxy(
        pool: &SqlitePool,
        master_key: Option<&MasterKey>,
        proxy_id: &str,
    ) -> Result<ExportProxy, CoreError> {
        let key = master_key.ok_or(CoreError::Storage)?;
        let bytes: [u8; KEY_LEN] = key.as_bytes().try_into().map_err(|_| CoreError::Storage)?;
        let repository = SqliteProxyRepository::new(pool.clone(), MasterKey::from_bytes(bytes));
        let view = repository
            .get(&ProxyId(proxy_id.to_owned()))
            .await
            .map_err(|error| match error.code() {
                ErrorCode::ProxyNotFound => CoreError::StorageIntegrityFailed,
                _ => error,
            })?;
        Ok(ExportProxy {
            kind: view.kind,
            server: view.server,
            port: view.port,
            options: view.options,
            credential_fields: view.credential_fields,
            credentials_removed: true,
        })
    }

    /// 文档 → 领域导入输入；字段已由 [`parse_document`] 校验。
    ///
    /// # Errors
    /// 档案数量超限或指纹无法还原为领域规格。
    pub fn import_inputs(document: &ExportDocument) -> Result<Vec<ImportProfile>, CoreError> {
        if document.profiles.len() > MAX_IMPORT_PROFILES {
            return Err(CoreError::validation(
                ErrorCode::ValidationFailed,
                format!("profiles must contain at most {MAX_IMPORT_PROFILES} profiles"),
            ));
        }
        let groups: BTreeMap<&str, i64> = document
            .groups
            .iter()
            .map(|group| (group.name.as_str(), group.sort_order.unwrap_or(0)))
            .collect();
        let colors: BTreeMap<&str, Option<&str>> = document
            .tags
            .iter()
            .map(|tag| (tag.name.as_str(), tag.color.as_deref()))
            .collect();
        document
            .profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| {
                let fingerprint = parse_fingerprint(&profile.fingerprint).map_err(|reason| {
                    CoreError::validation(
                        ErrorCode::ValidationFailed,
                        format!("profiles[{index}].fingerprint {reason}"),
                    )
                })?;
                Ok(ImportProfile {
                    source_profile_id: profile.source_profile_id.clone(),
                    name: profile.name.clone(),
                    group: profile.group.clone(),
                    group_sort_order: profile
                        .group
                        .as_deref()
                        .and_then(|name| groups.get(name).copied())
                        .unwrap_or(0),
                    tags: profile
                        .tags
                        .iter()
                        .map(|name| ImportTag {
                            name: name.clone(),
                            color: colors
                                .get(name.as_str())
                                .copied()
                                .flatten()
                                .map(str::to_owned),
                        })
                        .collect(),
                    notes: profile.notes.clone(),
                    kernel_version: profile.kernel_version.clone(),
                    fingerprint,
                    mode: profile.runtime.mode,
                    automation_api: profile.runtime.automation_api,
                    start_url: profile.runtime.start_url.clone(),
                    proxy: profile.proxy.as_ref().map(|proxy| ImportProxy {
                        kind: proxy.kind,
                        server: proxy.server.clone(),
                        port: proxy.port,
                        options: proxy.options.clone(),
                    }),
                })
            })
            .collect()
    }

    /// 容器头部；版本、KDF 名称、Argon2id 参数与 salt 全在字符串内部。
    #[derive(Debug, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Header {
        v: u32,
        envelope: u32,
        kdf: String,
        m: u32,
        t: u32,
        p: u32,
        salt: String,
    }

    /// 加密明文；返回 `profile-encrypted-v1.<hex(header)>.<hex(nonce||ciphertext+tag)>`。
    ///
    /// # Errors
    /// 口令长度非法或加密失败。
    pub fn seal(passphrase: &Passphrase, plaintext: &[u8]) -> Result<String, CoreError> {
        if !passphrase.is_valid_length() {
            return Err(invalid_passphrase());
        }
        let mut salt = [0_u8; SALT_LEN];
        OsRng.fill_bytes(&mut salt);
        let mut key = derive_key(
            passphrase.as_str(),
            &salt,
            KDF_M_COST,
            KDF_T_COST,
            KDF_P_COST,
        )?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| CoreError::Storage)?;
        key.zeroize();
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let aad = aad(ENVELOPE_VERSION);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| CoreError::Storage)?;
        let header = Header {
            v: CONTAINER_VERSION,
            envelope: ENVELOPE_VERSION,
            kdf: "argon2id".to_owned(),
            m: KDF_M_COST,
            t: KDF_T_COST,
            p: KDF_P_COST,
            salt: hex(&salt),
        };
        let header = serde_json::to_vec(&header).map_err(|_| CoreError::Storage)?;
        let mut sealed = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        sealed.extend_from_slice(&nonce[..]);
        sealed.extend_from_slice(&ciphertext);
        Ok(format!(
            "{CONTAINER_PREFIX}.{}.{}",
            hex(&header),
            hex(&sealed)
        ))
    }

    /// 解密容器；口令错误、容器被篡改或版本不符都失败。
    ///
    /// # Errors
    /// 容器形状不合法、KDF 参数越界、版本不符或认证失败。
    pub fn open(passphrase: &Passphrase, container: &str) -> Result<Vec<u8>, CoreError> {
        if !passphrase.is_valid_length() {
            return Err(invalid_passphrase());
        }
        let mut parts = container.split('.');
        let (Some(prefix), Some(header), Some(body), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(malformed());
        };
        if prefix != CONTAINER_PREFIX {
            return Err(malformed());
        }
        let header = unhex(header).ok_or_else(malformed)?;
        let header: Header = serde_json::from_slice(&header).map_err(|_| malformed())?;
        if header.v != CONTAINER_VERSION || header.kdf != "argon2id" {
            return Err(malformed());
        }
        // 版本参与 AAD，因此未知 envelope 版本既不能解密也不能被接受。
        if header.envelope != ENVELOPE_VERSION {
            return Err(malformed());
        }
        if header.m == 0
            || header.m > MAX_M_COST
            || header.t == 0
            || header.t > MAX_T_COST
            || header.p == 0
            || header.p > MAX_P_COST
        {
            return Err(malformed());
        }
        let salt = unhex(&header.salt).ok_or_else(malformed)?;
        if !(8..=64).contains(&salt.len()) {
            return Err(malformed());
        }
        let sealed = unhex(body).ok_or_else(malformed)?;
        if sealed.len() < NONCE_LEN + 16 {
            return Err(malformed());
        }
        let mut key = derive_key(passphrase.as_str(), &salt, header.m, header.t, header.p)?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| CoreError::Storage)?;
        key.zeroize();
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let aad = aad(header.envelope);
        cipher
            .decrypt(
                &nonce_array(nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| wrong_passphrase())
    }

    /// AAD：绑定导出域与 envelope 版本，换版本或换用途都无法通过认证。
    fn aad(version: u32) -> Vec<u8> {
        format!("mien/profile-export/v{version}").into_bytes()
    }

    fn derive_key(
        passphrase: &str,
        salt: &[u8],
        m_cost: u32,
        t_cost: u32,
        p_cost: u32,
    ) -> Result<[u8; KEY_LEN], CoreError> {
        let params =
            Params::new(m_cost, t_cost, p_cost, Some(KEY_LEN)).map_err(|_| CoreError::Storage)?;
        let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut key = [0_u8; KEY_LEN];
        hasher
            .hash_password_into(passphrase.as_bytes(), salt, &mut key)
            .map_err(|_| CoreError::Storage)?;
        Ok(key)
    }

    fn invalid_passphrase() -> CoreError {
        CoreError::validation(
            ErrorCode::ValidationFailed,
            format!("passphrase must be {MIN_PASSPHRASE_LEN}-{MAX_PASSPHRASE_LEN} characters"),
        )
    }

    fn wrong_passphrase() -> CoreError {
        CoreError::validation(
            ErrorCode::ValidationFailed,
            "passphrase does not decrypt this payload",
        )
    }

    fn malformed() -> CoreError {
        CoreError::validation(
            ErrorCode::ValidationFailed,
            "payload is not a profile-encrypted-v1 container",
        )
    }

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push(char::from_digit(u32::from(byte >> 4), 16).expect("nibble"));
            out.push(char::from_digit(u32::from(byte & 0x0f), 16).expect("nibble"));
        }
        out
    }

    fn unhex(text: &str) -> Option<Vec<u8>> {
        if text.len() % 2 != 0 {
            return None;
        }
        let mut out = Vec::with_capacity(text.len() / 2);
        let mut high: Option<u8> = None;
        for byte in text.bytes() {
            let digit = (byte as char).to_digit(16)? as u8;
            match high.take() {
                Some(upper) => out.push((upper << 4) | digit),
                None => high = Some(digit),
            }
        }
        Some(out)
    }

    fn valid_text(text: &str, min: usize, max: usize) -> bool {
        let length = text.chars().count();
        (min..=max).contains(&length)
    }

    fn is_color(text: &str) -> bool {
        let mut bytes = text.bytes();
        if bytes.next() != Some(b'#') || text.len() != 7 {
            return false;
        }
        text[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    fn is_kernel_version(text: &str) -> bool {
        let parts: Vec<_> = text.split('.').collect();
        parts.len() == 4
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    }

    fn is_dotted_version(text: &str) -> bool {
        let parts: Vec<_> = text.split('.').collect();
        !parts.is_empty()
            && parts.len() <= 4
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    }

    fn is_language(text: &str) -> bool {
        let mut parts = text.split('-');
        let Some(language) = parts.next() else {
            return false;
        };
        (2..=3).contains(&language.len())
            && language.bytes().all(|byte| byte.is_ascii_alphabetic())
            && parts.all(|part| {
                (2..=8).contains(&part.len())
                    && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
    }

    fn is_timezone(text: &str) -> bool {
        !text.is_empty()
            && text.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-' | b'/')
            })
            && !text.contains("//")
    }

    /// `^[^@/?#\s]+$`：userinfo、路径、查询与片段都不能藏进 server。
    fn is_proxy_server(text: &str) -> bool {
        !text.is_empty()
            && !text.chars().any(|character| {
                character.is_whitespace() || matches!(character, '@' | '/' | '?' | '#')
            })
    }

    /// 与契约 `propertyNames` 等价的秘密键检测（大小写不敏感），逐层递归。
    fn is_secret_key(key: &str) -> bool {
        let lowered = key.to_ascii_lowercase();
        const TOKENS: [&str; 11] = [
            "password",
            "passphrase",
            "pwd",
            "psk",
            "private",
            "secret",
            "token",
            "credential",
            "cookie",
            "uuid",
            "bearer",
        ];
        if TOKENS.iter().any(|token| lowered.contains(token)) {
            return true;
        }
        let compact = lowered.replace(['_', '-'], "");
        compact == "apikey"
            || compact == "presharedkey"
            || compact == "auth"
            || compact == "authstr"
    }

    fn valid_option_value(value: &Value) -> bool {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
            Value::Array(items) => items.iter().all(valid_option_value),
            Value::Object(map) => map
                .iter()
                .all(|(key, item)| !is_secret_key(key) && valid_option_value(item)),
        }
    }

    fn is_credential_field_name(text: &str) -> bool {
        let mut bytes = text.bytes();
        matches!(bytes.next(), Some(byte) if byte.is_ascii_lowercase())
            && text.len() <= 64
            && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    }

    /// RFC 3339 UTC：`YYYY-MM-DDTHH:MM:SS(.fff)?Z`。
    fn is_exported_at(text: &str) -> bool {
        if !text.is_ascii() || text.len() < 20 || !text.ends_with('Z') {
            return false;
        }
        let bytes = text.as_bytes();
        if bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes[10] != b'T'
            || bytes[13] != b':'
            || bytes[16] != b':'
        {
            return false;
        }
        let head_ok = bytes[..19]
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7 | 10 | 13 | 16) || byte.is_ascii_digit());
        if !head_ok || !(1..=12).contains(&text[5..7].parse::<u32>().unwrap_or(0)) {
            return false;
        }
        let tail = &bytes[19..bytes.len() - 1];
        tail.is_empty()
            || (tail.len() > 1 && tail[0] == b'.' && tail[1..].iter().all(u8::is_ascii_digit))
    }
}

/// 一次更新档案本体、代理绑定与分组标签，全部在同一个事务里。
///
/// 分成三次提交时，任何一步失败都会留下半更新状态：例如档案名改了、代理绑定
/// 没改，用户看到的是两者不一致的结果。这里要么全生效，要么全不生效。
///
/// # Errors
///
/// 档案不存在或已删除、名称为空或过长、写库失败。
pub async fn update_atomic(
    pool: &SqlitePool,
    profile_id: &str,
    patch: crate::domain::profile::ProfilePatch,
    proxy_id: Option<Option<&str>>,
    group_id: Option<Option<&str>>,
    tags: Option<&[String]>,
) -> Result<crate::domain::profile::Profile, CoreError> {
    let mut transaction = pool.begin().await.map_err(map_sqlx_error)?;

    // 档案本体：与仓储的 `update_fields` 保持同一组条件与校验。
    if let Some(name) = &patch.name {
        if name.trim().is_empty() || name.chars().count() > 120 {
            return Err(CoreError::validation(
                crate::error::ErrorCode::ValidationFailed,
                "name must be 1-120 characters",
            ));
        }
    }
    let fingerprint = patch
        .fingerprint
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| CoreError::Storage)?;
    let now = crate::storage::now_utc();
    let affected = sqlx::query(
        "UPDATE profiles SET name=COALESCE(?1,name),notes=COALESCE(?2,notes),\
         fingerprint_json=COALESCE(?3,fingerprint_json),start_url=COALESCE(?4,start_url),\
         kernel_version=COALESCE(?5,kernel_version),mode=COALESCE(?6,mode),\
         automation_api=COALESCE(?7,automation_api),updated_at=?8 \
         WHERE id=?9 AND status<>'deleted'",
    )
    .bind(&patch.name)
    .bind(&patch.notes)
    .bind(fingerprint)
    .bind(&patch.start_url)
    .bind(&patch.kernel_version)
    .bind(patch.mode.map(crate::domain::profile::ProfileMode::as_str))
    .bind(patch.automation_api.map(i64::from))
    .bind(&now)
    .bind(profile_id)
    .execute(&mut *transaction)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected();
    if affected == 0 {
        return Err(CoreError::NotFound);
    }

    if let Some(proxy) = proxy_id {
        sqlx::query("UPDATE profiles SET proxy_id=?1 WHERE id=?2")
            .bind(proxy)
            .bind(profile_id)
            .execute(&mut *transaction)
            .await
            .map_err(map_sqlx_error)?;
    }

    if group_id.is_some() || tags.is_some() {
        let current_group: Option<Option<String>> =
            sqlx::query_scalar("SELECT group_id FROM profiles WHERE id=?1")
                .bind(profile_id)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(map_sqlx_error)?;
        let group = match group_id {
            Some(value) => value.map(str::to_owned),
            None => current_group.flatten(),
        };
        let kept_tags: Vec<String> = match tags {
            Some(tags) => tags.to_vec(),
            None => sqlx::query_scalar(
                "SELECT t.name FROM tags t JOIN profile_tags pt ON pt.tag_id = t.id \
                 WHERE pt.profile_id=?1 ORDER BY t.name",
            )
            .bind(profile_id)
            .fetch_all(&mut *transaction)
            .await
            .map_err(map_sqlx_error)?,
        };
        sqlx::query("UPDATE profiles SET group_id=?1 WHERE id=?2")
            .bind(group.as_deref())
            .bind(profile_id)
            .execute(&mut *transaction)
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query("DELETE FROM profile_tags WHERE profile_id=?1")
            .bind(profile_id)
            .execute(&mut *transaction)
            .await
            .map_err(map_sqlx_error)?;
        for tag in &kept_tags {
            sqlx::query(
                "INSERT OR IGNORE INTO profile_tags (profile_id, tag_id) \
                 SELECT ?1, id FROM tags WHERE name=?2",
            )
            .bind(profile_id)
            .bind(tag)
            .execute(&mut *transaction)
            .await
            .map_err(map_sqlx_error)?;
        }
    }

    transaction.commit().await.map_err(map_sqlx_error)?;

    // 提交后再读回：返回的是最终状态，而不是拼出来的视图。
    let row = sqlx::query(
        "SELECT id,name,status,fingerprint_json,start_url,notes,kernel_version,mode,\
         automation_api,proxy_id,created_at,updated_at,archived_at,deleted_at,deletion_error \
         FROM profiles WHERE id=?1",
    )
    .bind(profile_id)
    .fetch_one(pool)
    .await
    .map_err(map_sqlx_error)?;
    crate::storage::sqlite::profile_from_row(&row)
}
