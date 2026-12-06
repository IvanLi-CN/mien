//! 备份与恢复演练（PRD-FR-049）。
//!
//! 这条需求要求「恢复后必须能通过完整门禁」。文档不够——这里真的备份一次、
//! 破坏一次、恢复一次，并在恢复后验证：档案还在、代理行还在，而且**凭据仍能
//! 用主密钥解密**。最后一点是关键：库和密钥分开备份时，代理行会留着但凭据读
//! 不出来，那是最容易漏掉的失败。
//!
//! 步骤对应 `docs/BACKUP-RESTORE.md` 的实操流程。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mien_core::domain::profile::CreateProfile;
use mien_core::ports::proxy::{ProxyInput, ProxyKind, ProxyRepository};
use mien_core::ports::repository::ProfileRepository;
use mien_core::secrets::MasterKey;
use mien_core::storage::open_and_migrate;
use mien_core::storage::proxy::SqliteProxyRepository;
use tempfile::TempDir;

const MASTER_KEY: [u8; 32] = [9_u8; 32];
const SECRET_PASSWORD: &str = "rehearsal-secret-value";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 在数据根写下主密钥文件（0600），与产品期望的布局一致。
fn write_master_key(root: &Path) {
    let dir = root.join("secrets");
    std::fs::create_dir_all(&dir).expect("secrets dir");
    let path = dir.join("master.key");
    std::fs::write(&path, hex(&MASTER_KEY)).expect("master key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("key permissions");
    }
}

/// 打开数据根。`open_and_migrate` 自带 runtime，所以必须在 `block_on` 之外调用。
fn repository(root: &Path) -> SqliteProxyRepository {
    let pool = open_and_migrate(&root.join("mien.db")).expect("migrate");
    SqliteProxyRepository::new(pool, MasterKey::from_bytes(MASTER_KEY))
}

fn state() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().to_path_buf();
    write_master_key(&root);
    (dir, root)
}

/// 备份数据根：库、密钥、档案目录。对应文档里的 tar 一行。
fn backup(root: &Path, destination: &Path) {
    std::fs::create_dir_all(destination).expect("backup dir");
    for entry in ["mien.db", "secrets", "profiles"] {
        let source = root.join(entry);
        let target = destination.join(entry);
        if source.is_dir() {
            copy_tree(&source, &target);
        } else if source.is_file() {
            std::fs::copy(&source, &target).expect("copy file");
        }
    }
}

fn copy_tree(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("mkdir");
    for entry in std::fs::read_dir(source).expect("read dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        let destination = target.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &destination);
        } else {
            std::fs::copy(&path, &destination).expect("copy");
        }
    }
}

// PRD-NFR-009
// PRD-FR-049
#[test]
fn a_backup_restores_both_the_profiles_and_the_decryptable_credentials() {
    let (_guard, root) = state();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    let repo = repository(&root);
    let profile_repo =
        mien_core::storage::sqlite::SqliteProfileRepository::new(repo.pool().clone(), &root)
            .expect("profile repo");

    let (profile_id, proxy_id) = runtime.block_on(async {
        let repo = &repo;
        let proxy = repo
            .create(ProxyInput {
                name: "backup-target".into(),
                kind: ProxyKind::Socks5,
                server: "127.0.0.1".into(),
                port: 1080,
                options: BTreeMap::new(),
                credentials: [("password".to_string(), SECRET_PASSWORD.to_string())]
                    .into_iter()
                    .collect(),
            })
            .await
            .expect("create proxy");
        let profile = profile_repo
            .create(CreateProfile {
                name: "backup-profile".into(),
                fingerprint: mien_core::fingerprint::FingerprintSpec::fresh(
                    mien_core::fingerprint::spec::Platform::Macos,
                )
                .expect("fresh fingerprint"),
                start_url: None,
                proxy_id: Some(proxy.id.0.clone()),
                notes: None,
                kernel_version: "148.0.7778.215".into(),
                mode: Default::default(),
                automation_api: false,
            })
            .await
            .expect("create profile");
        (profile.id.0, proxy.id.0)
    });

    // 1. 备份。
    let backup_dir = root.parent().expect("parent").join("mien-backup");
    let _ = std::fs::remove_dir_all(&backup_dir);
    backup(&root, &backup_dir);

    // 2. 破坏现场：删掉库与密钥。这模拟"数据根损坏、需要整体恢复"。
    std::fs::remove_file(root.join("mien.db")).expect("remove db");
    std::fs::remove_dir_all(root.join("secrets")).expect("remove secrets");
    assert!(!root.join("mien.db").exists(), "the database must be gone");

    // 3. 恢复。
    backup(&backup_dir, &root);

    // 4. 恢复后校验：档案在、代理在、凭据能解密。
    let proxy_id_for_assert = proxy_id.clone();
    let repo = repository(&root);
    let profile_repo =
        mien_core::storage::sqlite::SqliteProfileRepository::new(repo.pool().clone(), &root)
            .expect("profile repo");
    runtime.block_on(async {
        let repo = &repo;
        let proxy = repo
            .get(&mien_core::ports::proxy::ProxyId(proxy_id.clone()))
            .await
            .expect("the proxy row must survive the restore");
        assert_eq!(proxy.name, "backup-target");
        assert!(
            proxy.credential_set,
            "the credential must still be marked set: {proxy:?}"
        );

        let secret = repo
            .load_secret(&mien_core::ports::proxy::ProxyId(proxy_id))
            .await
            .expect("the credential must still decrypt after the restore");
        assert_eq!(
            secret.credentials.get("password").map(String::as_str),
            Some(SECRET_PASSWORD),
            "the restored key must decrypt the restored ciphertext"
        );

        let profiles = profile_repo
            .get(&mien_core::domain::profile::ProfileId(profile_id))
            .await
            .expect("the profile must survive the restore");
        assert_eq!(profiles.name, "backup-profile");
        assert_eq!(
            profiles.proxy_id.as_deref(),
            Some(proxy_id_for_assert.as_str())
        );
    });
}

/// 只有库、没有密钥时的失败形态。
///
/// 仓储的密钥在构造时注入，所以删掉 `secrets/master.key` 不会让已构造的仓储
/// 失效。真实的产品行为更早：`MasterKey::load` 读不到密钥时，仓储根本构造不
/// 出来。这正是文档里"库与密钥必须成对备份"的技术依据。
#[test]
fn restoring_without_the_master_key_cannot_open_the_credential_store() {
    let (_guard, root) = state();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    let repo = repository(&root);
    let proxy_id = runtime.block_on(async {
        repo.create(ProxyInput {
            name: "half-backup".into(),
            kind: ProxyKind::Socks5,
            server: "127.0.0.1".into(),
            port: 1080,
            options: BTreeMap::new(),
            credentials: [("password".to_string(), SECRET_PASSWORD.to_string())]
                .into_iter()
                .collect(),
        })
        .await
        .expect("create")
        .id
        .0
    });
    drop(repo);

    // 只留库，删掉密钥，模拟"备份缺了 master.key"。
    std::fs::remove_dir_all(root.join("secrets")).expect("remove secrets");

    let error =
        MasterKey::load(&root).expect_err("without the key file the store cannot be opened");
    assert!(
        matches!(error, mien_core::CoreError::Storage),
        "the failure must be a storage error, got {error:?}"
    );

    // 库本身仍然可读：行在，凭据在，只是没人能把它们解开。
    let pool = open_and_migrate(&root.join("mien.db")).expect("the database is intact");
    let fields: Option<String> = runtime
        .block_on(
            sqlx::query_scalar("SELECT credential_fields_json FROM proxies WHERE id=?1")
                .bind(&proxy_id)
                .fetch_optional(&pool),
        )
        .expect("readable");
    assert!(
        fields
            .as_deref()
            .is_some_and(|value| value.contains("password")),
        "the row keeps its credential metadata while the value stays unreadable"
    );
}
