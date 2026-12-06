//! 内核与协议引擎的安装记录。
//!
//! 表结构逐字来自 `docs/DATABASE-SCHEMA.md` 第 2 节，双哈希语义见
//! `docs/ARCHITECTURE.md`：`asset_sha256` 是发布资产的摘要，`binary_sha256`
//! 是解包后可执行文件的摘要，运行时只比对后者。
//!
//! 没有这张表时，启动校验拿刚算出的摘要跟它自己比，恒真——校验存在但不证明
//! 任何事。有记录后，一边是安装时的字节，另一边是现在的字节。
use sqlx::{Row, SqlitePool, sqlite::SqliteRow};

use crate::error::{CoreError, ErrorCode};

/// 一条内核安装记录，字段与 `kernel_installs` 一一对应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelInstallRecord {
    pub version: String,
    pub platform: String,
    pub path: String,
    pub asset_sha256: String,
    /// 解包前为 `None`；解包并校验后才写入。
    pub binary_sha256: Option<String>,
    pub manifest_json: String,
    pub active: bool,
    pub installed_at: String,
}

fn storage() -> CoreError {
    CoreError::Storage
}

/// 把能力清单序列化成 `manifest_json` 列的值。
///
/// 清单随安装一起留存，回滚与准入差异展示都依赖它，所以不能只存版本号。
///
/// # Errors
///
/// 清单无法序列化（实践上不会发生，字段都是 Owned 值）。
pub fn manifest_json(
    manifest: &crate::fingerprint::capability::CapabilityManifest,
) -> Result<String, CoreError> {
    serde_json::to_string(manifest).map_err(|_| CoreError::Storage)
}

/// 同一平台只允许一个生效版本；插入生效记录前先让其他版本失效。
async fn deactivate_others(
    pool: &SqlitePool,
    platform: &str,
    version: &str,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE kernel_installs SET active=0 WHERE platform=?1 AND version<>?2 AND active=1",
    )
    .bind(platform)
    .bind(version)
    .execute(pool)
    .await
    .map_err(|_| storage())?;
    Ok(())
}

/// 登记一次安装。同一 `(version, platform)` 重复登记时覆盖。
///
/// `active` 为真时，同平台其他版本会先失效——这是
/// `idx_kernel_active_per_platform` 的语义，应用层不该依赖约束报错。
///
/// # Errors
///
/// 写库失败。
pub async fn record(pool: &SqlitePool, install: &KernelInstallRecord) -> Result<(), CoreError> {
    if install.active {
        deactivate_others(pool, &install.platform, &install.version).await?;
    }
    sqlx::query(
        "INSERT INTO kernel_installs \
         (version,platform,path,asset_sha256,binary_sha256,manifest_json,active,installed_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8) \
         ON CONFLICT(version,platform) DO UPDATE SET \
           path=excluded.path, \
           asset_sha256=excluded.asset_sha256, \
           binary_sha256=excluded.binary_sha256, \
           manifest_json=excluded.manifest_json, \
           active=excluded.active, \
           installed_at=excluded.installed_at",
    )
    .bind(&install.version)
    .bind(&install.platform)
    .bind(&install.path)
    .bind(&install.asset_sha256)
    .bind(&install.binary_sha256)
    .bind(&install.manifest_json)
    .bind(i64::from(install.active))
    .bind(&install.installed_at)
    .execute(pool)
    .await
    .map_err(|_| storage())?;
    Ok(())
}

/// 记录解包后的可执行文件摘要；此时才具备"运行时只比对 `binary_sha256`"的条件。
///
/// # Errors
///
/// 该 `(version, platform)` 没有安装记录，或写库失败。
pub async fn set_binary_sha256(
    pool: &SqlitePool,
    version: &str,
    platform: &str,
    binary_sha256: &str,
) -> Result<(), CoreError> {
    let affected =
        sqlx::query("UPDATE kernel_installs SET binary_sha256=?1 WHERE version=?2 AND platform=?3")
            .bind(binary_sha256.to_ascii_lowercase())
            .bind(version)
            .bind(platform)
            .execute(pool)
            .await
            .map_err(|_| storage())?
            .rows_affected();
    if affected == 0 {
        return Err(CoreError::validation(
            ErrorCode::KernelChecksumMismatch,
            "kernel has no install record; install it before recording a digest",
        ));
    }
    Ok(())
}

/// 读取一条安装记录。
///
/// # Errors
///
/// 读库失败。
pub async fn lookup(
    pool: &SqlitePool,
    version: &str,
    platform: &str,
) -> Result<Option<KernelInstallRecord>, CoreError> {
    let row = sqlx::query(
        "SELECT version,platform,path,asset_sha256,binary_sha256,manifest_json,active,installed_at \
         FROM kernel_installs WHERE version=?1 AND platform=?2",
    )
    .bind(version)
    .bind(platform)
    .fetch_optional(pool)
    .await
    .map_err(|_| storage())?;
    Ok(row.map(from_row))
}

/// 全部安装记录，活跃版本在前。
///
/// # Errors
///
/// 读库失败。
pub async fn list(pool: &SqlitePool) -> Result<Vec<KernelInstallRecord>, CoreError> {
    let rows = sqlx::query(
        "SELECT version,platform,path,asset_sha256,binary_sha256,manifest_json,active,installed_at \
         FROM kernel_installs ORDER BY active DESC, installed_at DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| storage())?;
    Ok(rows.into_iter().map(from_row).collect())
}

fn from_row(row: SqliteRow) -> KernelInstallRecord {
    KernelInstallRecord {
        version: row.get("version"),
        platform: row.get("platform"),
        path: row.get("path"),
        asset_sha256: row.get("asset_sha256"),
        binary_sha256: row.get("binary_sha256"),
        manifest_json: row.get("manifest_json"),
        active: row.get::<i64, _>("active") == 1,
        installed_at: row.get("installed_at"),
    }
}

/// 某平台当前生效的安装。
///
/// # Errors
///
/// 读库失败。
pub async fn active(
    pool: &SqlitePool,
    platform: &str,
) -> Result<Option<KernelInstallRecord>, CoreError> {
    let row = sqlx::query(
        "SELECT version,platform,path,asset_sha256,binary_sha256,manifest_json,active,installed_at \
         FROM kernel_installs WHERE platform=?1 AND active=1",
    )
    .bind(platform)
    .fetch_optional(pool)
    .await
    .map_err(|_| storage())?;
    Ok(row.map(from_row))
}

/// 校验磁盘上的可执行文件与安装记录一致。
///
/// 没有记录、或记录里还没有 `binary_sha256`（未解包）都拒绝：两者都意味着
/// "这份二进制没有被任何发布物证明过"。
///
/// # Errors
///
/// 未登记或未解包返回 `KernelChecksumMismatch`；摘要不符同样。
pub async fn verify(
    pool: &SqlitePool,
    version: &str,
    platform: &str,
    actual_sha256: &str,
) -> Result<(), CoreError> {
    let install = lookup(pool, version, platform).await?.ok_or_else(|| {
        CoreError::validation(
            ErrorCode::KernelChecksumMismatch,
            "kernel has no install record; install it before launching",
        )
    })?;
    let expected = install.binary_sha256.ok_or_else(|| {
        CoreError::validation(
            ErrorCode::KernelChecksumMismatch,
            "kernel is installed but its executable digest was never recorded",
        )
    })?;
    if expected != actual_sha256.to_ascii_lowercase() {
        return Err(CoreError::validation(
            ErrorCode::KernelChecksumMismatch,
            "kernel executable digest does not match the install record",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{now_utc, open_and_migrate};

    const HEX_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HEX_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// `open_and_migrate` 自带 runtime，所以这些用例用同步 `#[test]`。
    fn temp_db() -> (tempfile::TempDir, SqlitePool, tokio::runtime::Runtime) {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = open_and_migrate(&directory.path().join("mien.db")).expect("migrate");
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        (directory, pool, runtime)
    }

    fn install(version: &str, binary: Option<&str>, active: bool) -> KernelInstallRecord {
        KernelInstallRecord {
            version: version.to_owned(),
            platform: "macos-arm64".to_owned(),
            path: "/opt/mien/kernels".to_owned(),
            asset_sha256: HEX_A.to_owned(),
            binary_sha256: binary.map(str::to_owned),
            manifest_json: "{}".to_owned(),
            active,
            installed_at: now_utc(),
        }
    }

    // PRD-FR-050
    #[test]
    fn an_unregistered_kernel_is_refused() {
        let (_guard, pool, runtime) = temp_db();
        let error = runtime
            .block_on(verify(&pool, "148.0.7778.215", "macos-arm64", HEX_A))
            .expect_err("an unregistered kernel must not pass");
        assert_eq!(error.code(), ErrorCode::KernelChecksumMismatch);
        assert!(format!("{error}").contains("no install record"), "{error}");
    }

    #[test]
    fn an_install_without_a_binary_digest_is_refused() {
        let (_guard, pool, runtime) = temp_db();
        runtime
            .block_on(record(&pool, &install("148.0.7778.215", None, true)))
            .expect("record");
        let error = runtime
            .block_on(verify(&pool, "148.0.7778.215", "macos-arm64", HEX_A))
            .expect_err("a record without a digest proves nothing");
        assert!(
            format!("{error}").contains("never recorded"),
            "the message must name the missing digest: {error}"
        );
    }

    // PRD-FR-050
    #[test]
    fn a_swapped_binary_is_refused() {
        let (_guard, pool, runtime) = temp_db();
        runtime
            .block_on(record(&pool, &install("148.0.7778.215", Some(HEX_A), true)))
            .expect("record");
        runtime
            .block_on(verify(&pool, "148.0.7778.215", "macos-arm64", HEX_A))
            .expect("the recorded digest passes");
        let error = runtime
            .block_on(verify(&pool, "148.0.7778.215", "macos-arm64", HEX_B))
            .expect_err("a swapped kernel must be refused");
        assert_eq!(error.code(), ErrorCode::KernelChecksumMismatch);
    }

    #[test]
    fn recording_a_binary_digest_needs_an_install_row() {
        let (_guard, pool, runtime) = temp_db();
        let error = runtime
            .block_on(set_binary_sha256(
                &pool,
                "148.0.7778.215",
                "macos-arm64",
                HEX_A,
            ))
            .expect_err("no row means nothing to update");
        assert!(format!("{error}").contains("no install record"), "{error}");
    }

    // PRD-FR-054
    #[test]
    fn only_one_version_is_active_per_platform() {
        let (_guard, pool, runtime) = temp_db();
        runtime
            .block_on(record(&pool, &install("148.0.7778.215", Some(HEX_A), true)))
            .expect("first");
        runtime
            .block_on(record(&pool, &install("149.0.8000.100", Some(HEX_B), true)))
            .expect("second");

        let active = runtime
            .block_on(active(&pool, "macos-arm64"))
            .expect("query")
            .expect("an active install");
        assert_eq!(active.version, "149.0.8000.100");

        // 旧版本仍然并存，供回滚。
        let old = runtime
            .block_on(lookup(&pool, "148.0.7778.215", "macos-arm64"))
            .expect("query")
            .expect("the previous version is kept");
        assert!(!old.active);
        assert_eq!(old.binary_sha256.as_deref(), Some(HEX_A));
    }

    #[test]
    fn the_database_rejects_a_bad_platform_or_digest() {
        let (_guard, pool, runtime) = temp_db();
        let mut bad_platform = install("148.0.7778.215", Some(HEX_A), false);
        bad_platform.platform = "solaris".to_owned();
        assert!(
            runtime.block_on(record(&pool, &bad_platform)).is_err(),
            "the CHECK constraint must reject an unknown platform"
        );

        let mut bad_digest = install("148.0.7778.215", Some("not-a-digest"), false);
        bad_digest.binary_sha256 = Some("not-a-digest".to_owned());
        assert!(
            runtime.block_on(record(&pool, &bad_digest)).is_err(),
            "the CHECK constraint must reject a malformed digest"
        );
    }

    // PRD-FR-054
    #[test]
    fn reactivating_an_older_version_moves_the_active_slot() {
        let (_guard, pool, runtime) = temp_db();
        runtime
            .block_on(record(&pool, &install("148.0.7778.215", Some(HEX_A), true)))
            .expect("first");
        runtime
            .block_on(record(&pool, &install("149.0.8000.100", Some(HEX_B), true)))
            .expect("second");
        // 回滚：把旧版本重新设为生效。
        runtime
            .block_on(record(&pool, &install("148.0.7778.215", Some(HEX_A), true)))
            .expect("rollback");
        let active = runtime
            .block_on(active(&pool, "macos-arm64"))
            .expect("query")
            .expect("an active install");
        assert_eq!(active.version, "148.0.7778.215");
    }
}
