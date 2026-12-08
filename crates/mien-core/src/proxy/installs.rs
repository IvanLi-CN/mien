//! 协议引擎安装记录：安装阶段校验发布资产，运行时只校验可执行文件。
//!
//! 双哈希语义与 `kernel::installs` 相同，表结构见
//! `migrations/0009_kernel_installs.sql`：`asset_sha256` 是下载的发布资产摘要，
//! 安装时与钉住清单的 `sha256` 比对；`binary_sha256` 是解包后可执行文件摘要，
//! 运行时只比对它。把两者混用会让“安装的资产”与“正在跑的二进制”互相冒充。

use std::path::Path;

use sqlx::{Row, SqlitePool, sqlite::SqliteRow};

use crate::error::{CoreError, ErrorCode};

use super::engine::EngineBinary;

/// 一条协议引擎安装记录，字段与 `proxy_engine_installs` 一一对应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEngineInstallRecord {
    pub engine: String,
    pub version: String,
    pub platform: String,
    pub path: String,
    /// 发布资产摘要；安装时与清单 `sha256` 比对。
    pub asset_sha256: String,
    /// 解包后可执行文件摘要；解包前为 `None`，运行时只比对它。
    pub binary_sha256: Option<String>,
    pub manifest_json: String,
    pub license: String,
    pub source_url: String,
    pub active: bool,
    pub installed_at: String,
}

fn storage() -> CoreError {
    CoreError::Storage
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// 安装阶段：清单 `sha256` 是发布资产摘要，必须与安装记录里的 `asset_sha256` 一致。
///
/// 这是“这份引擎来自钉住的发布物”的唯一证明。清单缺失或摘要不符都返回
/// `PROXY_ENGINE_CHECKSUM_MISMATCH`：两者都无法证明资产来源，不能登记为已安装。
///
/// # Errors
///
/// 清单不是合法 JSON、没有 `sha256`，或摘要与 `asset_sha256` 不一致。
pub fn verify_asset_sha256(manifest_json: &str, asset_sha256: &str) -> Result<(), CoreError> {
    let manifest: serde_json::Value = serde_json::from_str(manifest_json).map_err(|_| {
        CoreError::validation(
            ErrorCode::ProxyEngineChecksumMismatch,
            "proxy engine manifest is invalid; the release asset cannot be verified",
        )
    })?;
    let expected = manifest
        .get("sha256")
        .and_then(serde_json::Value::as_str)
        .filter(|digest| is_hex_digest(digest))
        .ok_or_else(|| {
            CoreError::validation(
                ErrorCode::ProxyEngineChecksumMismatch,
                "proxy engine manifest has no release asset digest",
            )
        })?;
    if !asset_sha256.eq_ignore_ascii_case(expected) {
        return Err(CoreError::validation(
            ErrorCode::ProxyEngineChecksumMismatch,
            "release asset digest does not match the engine manifest",
        ));
    }
    Ok(())
}

/// 同一平台只允许一个生效版本；插入生效记录前先让其他版本失效。
async fn deactivate_others(
    pool: &SqlitePool,
    platform: &str,
    version: &str,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE proxy_engine_installs SET active=0 \
         WHERE platform=?1 AND version<>?2 AND active=1",
    )
    .bind(platform)
    .bind(version)
    .execute(pool)
    .await
    .map_err(|_| storage())?;
    Ok(())
}

/// 登记一次安装；登记前先校验发布资产摘要与清单一致。
///
/// 同一 `(engine, version, platform)` 重复登记时覆盖。
///
/// # Errors
///
/// 资产摘要与清单不符，或写库失败。
pub async fn record(
    pool: &SqlitePool,
    install: &ProxyEngineInstallRecord,
) -> Result<(), CoreError> {
    verify_asset_sha256(&install.manifest_json, &install.asset_sha256)?;
    if install.active {
        deactivate_others(pool, &install.platform, &install.version).await?;
    }
    sqlx::query(
        "INSERT INTO proxy_engine_installs \
         (engine,version,platform,path,asset_sha256,binary_sha256,manifest_json,license,source_url,active,installed_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
         ON CONFLICT(engine,version,platform) DO UPDATE SET \
           path=excluded.path, \
           asset_sha256=excluded.asset_sha256, \
           binary_sha256=excluded.binary_sha256, \
           manifest_json=excluded.manifest_json, \
           license=excluded.license, \
           source_url=excluded.source_url, \
           active=excluded.active, \
           installed_at=excluded.installed_at",
    )
    .bind(&install.engine)
    .bind(&install.version)
    .bind(&install.platform)
    .bind(&install.path)
    .bind(install.asset_sha256.to_ascii_lowercase())
    .bind(
        install
            .binary_sha256
            .as_ref()
            .map(|digest| digest.to_ascii_lowercase()),
    )
    .bind(&install.manifest_json)
    .bind(&install.license)
    .bind(&install.source_url)
    .bind(i64::from(install.active))
    .bind(&install.installed_at)
    .execute(pool)
    .await
    .map_err(|_| storage())?;
    Ok(())
}

/// 记录解包后的可执行文件摘要；运行时校验只比对这个值。
///
/// # Errors
///
/// 该 `(engine, version, platform)` 没有安装记录，或写库失败。
pub async fn set_binary_sha256(
    pool: &SqlitePool,
    engine: &str,
    version: &str,
    platform: &str,
    binary_sha256: &str,
) -> Result<(), CoreError> {
    let affected = sqlx::query(
        "UPDATE proxy_engine_installs SET binary_sha256=?1 \
         WHERE engine=?2 AND version=?3 AND platform=?4",
    )
    .bind(binary_sha256.to_ascii_lowercase())
    .bind(engine)
    .bind(version)
    .bind(platform)
    .execute(pool)
    .await
    .map_err(|_| storage())?
    .rows_affected();
    if affected == 0 {
        return Err(CoreError::validation(
            ErrorCode::ProxyEngineNotFound,
            "proxy engine has no install record; install it before recording a digest",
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
    engine: &str,
    version: &str,
    platform: &str,
) -> Result<Option<ProxyEngineInstallRecord>, CoreError> {
    let row = sqlx::query(
        "SELECT engine,version,platform,path,asset_sha256,binary_sha256,manifest_json,license,source_url,active,installed_at \
         FROM proxy_engine_installs WHERE engine=?1 AND version=?2 AND platform=?3",
    )
    .bind(engine)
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
pub async fn list(pool: &SqlitePool) -> Result<Vec<ProxyEngineInstallRecord>, CoreError> {
    let rows = sqlx::query(
        "SELECT engine,version,platform,path,asset_sha256,binary_sha256,manifest_json,license,source_url,active,installed_at \
         FROM proxy_engine_installs ORDER BY active DESC, installed_at DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| storage())?;
    Ok(rows.into_iter().map(from_row).collect())
}

/// 某平台当前生效的安装。
///
/// # Errors
///
/// 读库失败。
pub async fn active(
    pool: &SqlitePool,
    platform: &str,
) -> Result<Option<ProxyEngineInstallRecord>, CoreError> {
    let row = sqlx::query(
        "SELECT engine,version,platform,path,asset_sha256,binary_sha256,manifest_json,license,source_url,active,installed_at \
         FROM proxy_engine_installs WHERE platform=?1 AND active=1",
    )
    .bind(platform)
    .fetch_optional(pool)
    .await
    .map_err(|_| storage())?;
    Ok(row.map(from_row))
}

fn from_row(row: SqliteRow) -> ProxyEngineInstallRecord {
    ProxyEngineInstallRecord {
        engine: row.get("engine"),
        version: row.get("version"),
        platform: row.get("platform"),
        path: row.get("path"),
        asset_sha256: row.get("asset_sha256"),
        binary_sha256: row.get("binary_sha256"),
        manifest_json: row.get("manifest_json"),
        license: row.get("license"),
        source_url: row.get("source_url"),
        active: row.get::<i64, _>("active") == 1,
        installed_at: row.get("installed_at"),
    }
}

impl ProxyEngineInstallRecord {
    /// 运行时校验：只比对 `binary_sha256` 与磁盘上的可执行文件。
    ///
    /// 安装阶段已经证明过 `asset_sha256` 与清单一致，运行时不再需要发布资产；
    /// 缺失文件返回 `PROXY_ENGINE_NOT_FOUND`，摘要不符返回
    /// `PROXY_ENGINE_CHECKSUM_MISMATCH`。没有 `binary_sha256`（未解包）同样视为
    /// 找不到可验证的引擎。
    ///
    /// # Errors
    ///
    /// 可执行文件缺失、未记录可执行文件摘要，或摘要不符。
    pub fn verified_binary(&self) -> Result<EngineBinary, CoreError> {
        let expected = self.binary_sha256.as_deref().ok_or_else(|| {
            CoreError::validation(
                ErrorCode::ProxyEngineNotFound,
                "proxy engine is installed but its executable digest was never recorded",
            )
        })?;
        let expected = expected.to_ascii_lowercase();
        let path = Path::new(&self.path);
        super::gateway::verify_binary_sha256(path, &expected)?;
        Ok(EngineBinary {
            path: path.to_path_buf(),
            sha256: expected,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::proxy::{
        engine::{EngineController, EngineState, RuntimeBinding},
        keys::OutboundSpec,
        test_support::Fake,
    };
    use crate::storage::{now_utc, open_and_migrate};

    const HEX_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HEX_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn temp_db() -> (tempfile::TempDir, SqlitePool, tokio::runtime::Runtime) {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = open_and_migrate(&directory.path().join("mien.db")).expect("migrate");
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        (directory, pool, runtime)
    }

    fn manifest(sha256: &str) -> String {
        serde_json::json!({
            "engine": "xray-core",
            "version": "v26.11.9",
            "platform": "macos-arm64",
            "sha256": sha256,
            "license": "MPL-2.0",
            "source_url": "https://github.com/XTLS/Xray-core/releases/tag/v26.11.9",
            "connection_reuse": true,
            "protocols": {
                "vless": {"tier": "A", "transports": ["tcp"], "tls_modes": ["none"], "obfuscation": []}
            }
        })
        .to_string()
    }

    fn install(
        version: &str,
        path: &Path,
        asset_sha256: &str,
        binary_sha256: Option<&str>,
    ) -> ProxyEngineInstallRecord {
        ProxyEngineInstallRecord {
            engine: "xray-core".to_owned(),
            version: version.to_owned(),
            platform: "macos-arm64".to_owned(),
            path: path.display().to_string(),
            asset_sha256: asset_sha256.to_owned(),
            binary_sha256: binary_sha256.map(str::to_owned),
            manifest_json: manifest(HEX_A),
            license: "MPL-2.0".to_owned(),
            source_url: "https://github.com/XTLS/Xray-core/releases/tag/v26.11.9".to_owned(),
            active: true,
            installed_at: now_utc(),
        }
    }

    fn digest(bytes: &[u8]) -> String {
        crate::proxy::keys::sha256(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn spec() -> OutboundSpec {
        let key =
            crate::proxy::keys::OutboundKey::new(format!("out:{}", "a".repeat(64))).expect("key");
        OutboundSpec {
            key: key.clone(),
            tag: key.to_string(),
            protocol: "vless".into(),
            settings: serde_json::Value::Null,
            stream_settings: serde_json::Value::Null,
            mux: Default::default(),
        }
    }

    fn binding(id: &str, spec: &OutboundSpec) -> RuntimeBinding {
        RuntimeBinding {
            runtime_id: id.to_owned(),
            outbound_key: spec.key.clone(),
            inbound_tag: format!("rt:{id}:in"),
            rule_tag: format!("rt:{id}:rule"),
            proxy_port: 41000,
        }
    }

    fn controller() -> (Arc<Fake>, EngineController<Fake>) {
        let api = Arc::new(Fake::default());
        let controller = EngineController::new(api.clone());
        controller.set_state(EngineState::Running);
        (api, controller)
    }

    /// 运行时的真实顺序：先校验可执行文件，再让控制器创建入站、出站与规则。
    fn runtime_attach(
        controller: &EngineController<Fake>,
        record: &ProxyEngineInstallRecord,
    ) -> Result<(), CoreError> {
        let binary = record.verified_binary()?;
        controller.register_binary(binary);
        let spec = spec();
        controller.acquire(binding("runtime", &spec), &spec)
    }

    fn assert_no_proxy_resources(api: &Fake) {
        assert!(api.ins.lock().unwrap().is_empty(), "no inbound may remain");
        assert!(
            api.outs.lock().unwrap().is_empty(),
            "no outbound may remain"
        );
        assert!(api.rules.lock().unwrap().is_empty(), "no rule may remain");
    }

    // VER-PROXY-004
    /// 安装阶段：清单 `sha256` 是发布资产摘要，必须与记录的 `asset_sha256` 一致。
    #[test]
    fn install_rejects_a_release_asset_that_does_not_match_the_manifest() {
        let (_guard, pool, runtime) = temp_db();
        let directory = tempfile::tempdir().expect("binary dir");
        let binary = directory.path().join("xray");
        std::fs::write(&binary, b"engine bytes").expect("write");
        let entry = install("v26.11.9-tampered", &binary, HEX_B, None);

        let error = runtime
            .block_on(record(&pool, &entry))
            .expect_err("a tampered release asset must not be recorded");
        assert_eq!(error.code(), ErrorCode::ProxyEngineChecksumMismatch);
        assert!(
            runtime
                .block_on(lookup(
                    &pool,
                    "xray-core",
                    "v26.11.9-tampered",
                    "macos-arm64"
                ))
                .expect("lookup")
                .is_none(),
            "a refused install must not write a row"
        );

        let (api, controller) = controller();
        assert!(
            runtime_attach(&controller, &entry).is_err(),
            "a refused install has no executable digest to verify"
        );
        assert_no_proxy_resources(&api);
    }

    // VER-PROXY-004
    /// 匹配的资产摘要登记成功后，运行时只读 `binary_sha256` 并接受同一份文件。
    #[test]
    fn a_matching_install_records_and_verifies_the_executable() {
        let (_guard, pool, runtime) = temp_db();
        let directory = tempfile::tempdir().expect("binary dir");
        let binary = directory.path().join("xray");
        std::fs::write(&binary, b"engine bytes").expect("write");
        let expected = digest(b"engine bytes");
        let entry = install("v26.11.9", &binary, HEX_A, Some(&expected));

        runtime
            .block_on(record(&pool, &entry))
            .expect("a matching asset digest is recorded");
        let stored = runtime
            .block_on(lookup(&pool, "xray-core", "v26.11.9", "macos-arm64"))
            .expect("lookup")
            .expect("the install row exists");
        assert_eq!(stored.asset_sha256, HEX_A);
        assert_eq!(stored.binary_sha256.as_deref(), Some(expected.as_str()));

        let verified = stored.verified_binary().expect("the executable verifies");
        assert_eq!(verified.path, binary);
        assert_eq!(verified.sha256, expected);
    }

    // VER-PROXY-004
    /// 文件缺失返回 `PROXY_ENGINE_NOT_FOUND`，且运行时路径不创建任何代理资源。
    #[test]
    fn a_missing_executable_reports_not_found_at_runtime() {
        let (_guard, pool, runtime) = temp_db();
        let directory = tempfile::tempdir().expect("binary dir");
        let missing = directory.path().join("missing-xray");
        let entry = install("v26.11.9", &missing, HEX_A, Some(HEX_A));
        runtime
            .block_on(record(&pool, &entry))
            .expect("the install row is valid");

        let (api, controller) = controller();
        let error = runtime_attach(&controller, &entry).expect_err("a missing file must fail");
        assert_eq!(error.code(), ErrorCode::ProxyEngineNotFound);
        assert_no_proxy_resources(&api);
    }

    // VER-PROXY-004
    /// 解包后的可执行文件被篡改：记录里的 `binary_sha256` 与磁盘字节不符。
    #[test]
    fn a_tampered_unpacked_executable_reports_a_checksum_mismatch() {
        let (_guard, pool, runtime) = temp_db();
        let directory = tempfile::tempdir().expect("binary dir");
        let binary = directory.path().join("xray");
        std::fs::write(&binary, b"engine bytes").expect("write");
        let entry = install("v26.11.9", &binary, HEX_A, Some(&digest(b"engine bytes")));
        runtime
            .block_on(record(&pool, &entry))
            .expect("the install row is valid");

        std::fs::write(&binary, b"tampered bytes").expect("tamper");
        let (api, controller) = controller();
        let error = runtime_attach(&controller, &entry).expect_err("a tampered file must fail");
        assert_eq!(error.code(), ErrorCode::ProxyEngineChecksumMismatch);
        assert_no_proxy_resources(&api);
    }

    // VER-PROXY-004
    /// 安装记录里的 `binary_sha256` 被换成不相符的值：安装阶段只证明资产来源，
    /// 运行时校验负责发现可执行文件与记录不符。
    #[test]
    fn a_mismatched_binary_digest_in_the_install_record_is_caught_at_runtime() {
        let (_guard, pool, runtime) = temp_db();
        let directory = tempfile::tempdir().expect("binary dir");
        let binary = directory.path().join("xray");
        std::fs::write(&binary, b"engine bytes").expect("write");
        let entry = install("v26.11.9", &binary, HEX_A, Some(HEX_B));
        runtime
            .block_on(record(&pool, &entry))
            .expect("the asset digest still matches the manifest");

        let (api, controller) = controller();
        let error = runtime_attach(&controller, &entry).expect_err("a replaced digest must fail");
        assert_eq!(error.code(), ErrorCode::ProxyEngineChecksumMismatch);
        assert_no_proxy_resources(&api);
    }

    // VER-PROXY-004
    /// 运行时只校验 `binary_sha256`：安装记录的 `asset_sha256` 即使不再匹配清单，
    /// 也不影响运行时可执行文件的验证。
    #[test]
    fn runtime_verification_reads_only_the_binary_digest() {
        let (_guard, pool, runtime) = temp_db();
        let directory = tempfile::tempdir().expect("binary dir");
        let binary = directory.path().join("xray");
        std::fs::write(&binary, b"engine bytes").expect("write");
        let expected = digest(b"engine bytes");
        let mut entry = install("v26.11.9", &binary, HEX_A, Some(&expected));
        runtime
            .block_on(record(&pool, &entry))
            .expect("the install row is valid");

        entry.asset_sha256 = HEX_B.to_owned();
        let verified = entry
            .verified_binary()
            .expect("runtime verification must not consult the release asset digest");
        assert_eq!(verified.sha256, expected);
    }

    // VER-PROXY-004
    /// 清单没有发布资产摘要时无法证明来源，安装被拒绝。
    #[test]
    fn a_manifest_without_a_release_digest_is_refused() {
        let error = verify_asset_sha256("{}", HEX_A).expect_err("no digest, no install");
        assert_eq!(error.code(), ErrorCode::ProxyEngineChecksumMismatch);
    }
}
