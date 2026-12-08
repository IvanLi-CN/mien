//! `runtimes` 的 `proxy_*` 绑定与 `proxy_outbounds` 引用计数的持久化。
//!
//! 契约：`docs/specs/browser-runtime/SPEC.md` REQ-RUNTIME-011、
//! `docs/specs/proxy-gateway/SPEC.md` REQ-PROXY-021 与
//! `docs/DATABASE-SCHEMA.md` §3。停止顺序是：确认进程组退出 → 快照四个
//! `proxy_*` 绑定 → 按快照 tag 删除路由和入站 → 在同一事务里递减非终态引用
//! 并清空四个绑定。
//!
//! 递减以「行仍非终态且仍持有 key」为条件：事务提交后绑定已清空，重试看到
//! 的是空绑定，不会重复递减。终态行只清空、不递减；`ref_count` 从不按行
//! 重新计算，因此残留的终态行不会把计数抬高。

use mien_core::error::{CoreError, ErrorCode};
use mien_core::runtime::ProxyAttachment;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use super::ApiError;

/// 一次运行时启动持久化的四个 `proxy_*` 绑定。
///
/// 停止路径先读这份快照，再按其中的 tag 删除资源；控制面重启后进程内绑定
/// 已经消失，快照是唯一的 tag 来源。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProxyBindings {
    pub port: Option<u16>,
    pub inbound_tag: Option<String>,
    pub outbound_key: Option<String>,
    pub rule_tag: Option<String>,
}

impl ProxyBindings {
    /// 从共享引擎的挂载结果构造绑定；tag 由运行时 id 派生，与引擎一致。
    pub(crate) fn from_attachment(runtime_id: &str, attachment: &ProxyAttachment) -> Self {
        Self {
            port: Some(attachment.port),
            inbound_tag: Some(mien_core::proxy::gateway::inbound_tag(runtime_id)),
            outbound_key: Some(attachment.outbound_key.clone()),
            rule_tag: Some(mien_core::proxy::gateway::rule_tag(runtime_id)),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.port.is_none()
            && self.inbound_tag.is_none()
            && self.outbound_key.is_none()
            && self.rule_tag.is_none()
    }
}

/// 一次释放事务的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProxyRelease {
    /// 事务开始时读到的绑定；调用方用它删除引擎资源。
    pub bindings: ProxyBindings,
    /// 只有真正执行了递减的那次调用为 `true`；重试为 `false`。
    pub decremented: bool,
}

/// 读取四个绑定，不做任何修改（清理顺序的第 2 步）。
pub(crate) async fn proxy_bindings(
    pool: &SqlitePool,
    profile_id: &str,
) -> Result<ProxyBindings, ApiError> {
    let row = sqlx::query(
        "SELECT proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag \
         FROM runtimes WHERE profile_id=?1",
    )
    .bind(profile_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| ApiError::storage(&error))?;
    Ok(row.as_ref().map(bindings_of).unwrap_or_default())
}

/// 在调用方的事务里递减并清空；重试安全。
///
/// 非终态行仍持有 key 时，`proxy_outbounds.ref_count` 必须至少为 1；缺失或
/// 已归零说明计数与行不一致，返回 `PROXY_OUTBOUND_REFCOUNT_MISMATCH` 并让
/// 事务回滚，绑定保留给下一次修复。
pub(crate) async fn release_proxy_bindings_in(
    transaction: &mut Transaction<'_, Sqlite>,
    profile_id: &str,
) -> Result<ProxyRelease, ApiError> {
    let row = sqlx::query(
        "SELECT state,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag \
         FROM runtimes WHERE profile_id=?1",
    )
    .bind(profile_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| ApiError::storage(&error))?;
    let Some(row) = row else {
        return Ok(ProxyRelease::default());
    };
    let state: String = row.get("state");
    let bindings = bindings_of(&row);
    let live = !matches!(state.as_str(), "stopped" | "crashed" | "failed");

    let mut decremented = false;
    if live {
        if let Some(key) = bindings.outbound_key.as_deref() {
            let updated = sqlx::query(
                "UPDATE proxy_outbounds SET ref_count=ref_count-1, updated_at=?2 \
                 WHERE outbound_key=?1 AND ref_count>0",
            )
            .bind(key)
            .bind(crate::profiles::mien_server_timestamp())
            .execute(&mut **transaction)
            .await
            .map_err(|error| ApiError::storage(&error))?;
            if updated.rows_affected() == 0 {
                return Err(mismatch());
            }
            decremented = true;
        }
    }

    if !bindings.is_empty() {
        sqlx::query(
            "UPDATE runtimes SET proxy_port=NULL, proxy_inbound_tag=NULL, \
             proxy_outbound_key=NULL, proxy_rule_tag=NULL, updated_at=?2 \
             WHERE profile_id=?1",
        )
        .bind(profile_id)
        .bind(crate::profiles::mien_server_timestamp())
        .execute(&mut **transaction)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    }

    Ok(ProxyRelease {
        bindings,
        decremented,
    })
}

/// 独立事务版本；用于不需要和其他写入合并的调用方。
#[cfg(test)]
pub(crate) async fn release_proxy_bindings(
    pool: &SqlitePool,
    profile_id: &str,
) -> Result<ProxyRelease, ApiError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    let release = release_proxy_bindings_in(&mut transaction, profile_id).await?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(release)
}

/// 在调用方的事务里为共享出站增加一次引用。
pub(crate) async fn acquire_proxy_outbound_in(
    transaction: &mut Transaction<'_, Sqlite>,
    key: &str,
) -> Result<(), ApiError> {
    let now = crate::profiles::mien_server_timestamp();
    let route_key = serde_json::json!({ "outbound_key": key }).to_string();
    sqlx::query(
        "INSERT INTO proxy_outbounds (outbound_key,route_key_json,ref_count,created_at,updated_at) \
         VALUES (?1,?2,1,?3,?3) \
         ON CONFLICT(outbound_key) DO UPDATE SET \
           ref_count=proxy_outbounds.ref_count+1, updated_at=excluded.updated_at",
    )
    .bind(key)
    .bind(route_key)
    .bind(now)
    .execute(&mut **transaction)
    .await
    .map_err(|error| ApiError::storage(&error))?;
    Ok(())
}

/// 当前共享出站的引用计数；行不存在时为 `None`。
#[cfg(test)]
pub(crate) async fn outbound_ref_count(
    pool: &SqlitePool,
    key: &str,
) -> Result<Option<i64>, ApiError> {
    sqlx::query_scalar::<_, i64>("SELECT ref_count FROM proxy_outbounds WHERE outbound_key=?1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .map_err(|error| ApiError::storage(&error))
}

/// 所有零引用出站：删除 Xray 出站失败时留下的孤儿，供重试清理。
pub(crate) async fn zero_ref_outbound_keys(pool: &SqlitePool) -> Result<Vec<String>, ApiError> {
    sqlx::query_scalar::<_, String>(
        "SELECT outbound_key FROM proxy_outbounds WHERE ref_count=0 ORDER BY outbound_key",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| ApiError::storage(&error))
}

/// 删除一个零引用行；删除前在 SQL 里重新确认计数为零。
///
/// 返回 `true` 表示行已删除；`false` 表示同一 key 又被获取引用，行必须保留。
pub(crate) async fn delete_zero_ref_outbound(
    pool: &SqlitePool,
    key: &str,
) -> Result<bool, ApiError> {
    let deleted = sqlx::query("DELETE FROM proxy_outbounds WHERE outbound_key=?1 AND ref_count=0")
        .bind(key)
        .execute(pool)
        .await
        .map_err(|error| ApiError::storage(&error))?;
    Ok(deleted.rows_affected() > 0)
}

fn bindings_of(row: &sqlx::sqlite::SqliteRow) -> ProxyBindings {
    ProxyBindings {
        port: row
            .get::<Option<i64>, _>("proxy_port")
            .and_then(|port| u16::try_from(port).ok()),
        inbound_tag: row.get("proxy_inbound_tag"),
        outbound_key: row.get("proxy_outbound_key"),
        rule_tag: row.get("proxy_rule_tag"),
    }
}

fn mismatch() -> ApiError {
    ApiError::from_core(CoreError::validation(
        ErrorCode::ProxyOutboundRefcountMismatch,
        "shared outbound refcount mismatch",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mien_core::runtime::{Isolation, RuntimeSnapshot, RuntimeState};
    use sqlx::SqlitePool;
    use tempfile::TempDir;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
    }

    fn pool() -> (TempDir, SqlitePool) {
        let dir = TempDir::new().expect("temp dir");
        let pool =
            mien_core::storage::open_and_migrate(&dir.path().join("mien.db")).expect("migrate");
        (dir, pool)
    }

    async fn seed_profile(pool: &SqlitePool, profile_id: &str) {
        sqlx::query(
            "INSERT INTO profiles (id,name,fingerprint_json,fingerprint_schema,kernel_version,mode,status,automation_api,created_at,updated_at) \
             VALUES (?1,'teardown','{}',1,'148','headful','active',0,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .bind(profile_id)
        .execute(pool)
        .await
        .expect("profile row");
    }

    async fn seed_runtime(pool: &SqlitePool, profile_id: &str, state: &str, key: Option<&str>) {
        sqlx::query(
            "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,pid,pgid,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag,updated_at) \
             VALUES (?1,?2,?3,'headful','enforced','enforced',1,1,?4,?5,?6,?7,'2026-01-01T00:00:00.000Z')",
        )
        .bind(format!("rt-{profile_id}"))
        .bind(profile_id)
        .bind(state)
        .bind(key.map(|_| 34567i64))
        .bind(key.map(|_| format!("rt:{profile_id}:in")))
        .bind(key)
        .bind(key.map(|_| format!("rt:{profile_id}:rule")))
        .execute(pool)
        .await
        .expect("runtime row");
    }

    /// The start-side row write, executed inside the caller's transaction so the
    /// row and the outbound reference commit together (`persist_started`).
    async fn seed_runtime_in(
        transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        profile_id: &str,
        state: &str,
        key: &str,
    ) {
        sqlx::query(
            "INSERT INTO runtimes (id,profile_id,state,mode,isolation,last_known_isolation,pid,pgid,proxy_port,proxy_inbound_tag,proxy_outbound_key,proxy_rule_tag,updated_at) \
             VALUES (?1,?2,?3,'headful','enforced','enforced',1,1,34567,?4,?5,?6,'2026-01-01T00:00:00.000Z')",
        )
        .bind(format!("rt-{profile_id}"))
        .bind(profile_id)
        .bind(state)
        .bind(format!("rt:{profile_id}:in"))
        .bind(key)
        .bind(format!("rt:{profile_id}:rule"))
        .execute(&mut **transaction)
        .await
        .expect("runtime row");
    }

    async fn seed_outbound(pool: &SqlitePool, key: &str, ref_count: i64) {
        sqlx::query(
            "INSERT INTO proxy_outbounds (outbound_key,route_key_json,ref_count,created_at,updated_at) \
             VALUES (?1,'{}',?2,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .bind(key)
        .bind(ref_count)
        .execute(pool)
        .await
        .expect("outbound row");
    }

    async fn row_bindings(pool: &SqlitePool, profile_id: &str) -> ProxyBindings {
        proxy_bindings(pool, profile_id).await.expect("bindings")
    }

    /// VER-RUNTIME-011：递减与清空同事务完成；重试不再递减。
    #[test]
    fn a_release_decrements_and_clears_once() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            seed_profile(&pool, "p1").await;
            seed_profile(&pool, "p2").await;
            seed_runtime(&pool, "p1", "running", Some("out:shared")).await;
            seed_runtime(&pool, "p2", "running", Some("out:shared")).await;
            seed_outbound(&pool, "out:shared", 2).await;

            let first = release_proxy_bindings(&pool, "p1")
                .await
                .expect("first release");
            assert!(first.decremented);
            assert_eq!(first.bindings.outbound_key.as_deref(), Some("out:shared"));
            assert_eq!(first.bindings.port, Some(34567));
            assert_eq!(first.bindings.inbound_tag.as_deref(), Some("rt:p1:in"));
            assert_eq!(first.bindings.rule_tag.as_deref(), Some("rt:p1:rule"));
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(1)
            );
            assert!(row_bindings(&pool, "p1").await.is_empty());

            let retry = release_proxy_bindings(&pool, "p1").await.expect("retry");
            assert!(!retry.decremented, "a retry must not decrement twice");
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(1),
                "the other non-terminal runtime still holds the reference"
            );
        });
    }

    // VER-PROXY-021
    /// 归零删除与同 key 启动交错时，写锁（单连接池 + SQLite 单写者）让删除
    /// 等待启动事务提交；`ref_count=0` 的条件删除因此不会删掉新运行时刚获取
    /// 的引用，也不会清空它的四个绑定。
    #[test]
    fn a_zero_ref_sweep_cannot_delete_an_outbound_a_start_is_acquiring() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            seed_profile(&pool, "old").await;
            seed_runtime(&pool, "old", "running", Some("out:shared")).await;
            seed_outbound(&pool, "out:shared", 1).await;
            let released = release_proxy_bindings(&pool, "old").await.expect("release");
            assert!(released.decremented);
            assert_eq!(
                zero_ref_outbound_keys(&pool).await.unwrap(),
                vec!["out:shared"],
                "the released key is a zero-reference orphan"
            );

            seed_profile(&pool, "new").await;
            // The start-side row and the reference commit together, exactly as
            // `persist_started` does, while the sweep below is issued.
            let mut start = pool.begin().await.expect("start transaction");
            seed_runtime_in(&mut start, "new", "running", "out:shared").await;
            acquire_proxy_outbound_in(&mut start, "out:shared")
                .await
                .expect("acquire");
            let sweep_pool = pool.clone();
            let sweep =
                tokio::spawn(
                    async move { delete_zero_ref_outbound(&sweep_pool, "out:shared").await },
                );
            // The sweep blocks on the only pooled connection until the start
            // transaction commits; the conditional delete then sees ref_count 1.
            tokio::task::yield_now().await;
            start.commit().await.expect("commit start");
            assert!(
                !sweep.await.expect("sweep task").expect("sweep result"),
                "the sweep must not delete a row the new start acquired"
            );
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(1),
                "the new start's reference survives the sweep"
            );
            let bindings = row_bindings(&pool, "new").await;
            assert_eq!(bindings.port, Some(34567), "the port binding survives");
            assert_eq!(
                bindings.inbound_tag.as_deref(),
                Some("rt:new:in"),
                "the inbound binding survives"
            );
            assert_eq!(bindings.outbound_key.as_deref(), Some("out:shared"));
            assert_eq!(bindings.rule_tag.as_deref(), Some("rt:new:rule"));
        });
    }

    // VER-PROXY-021
    /// 旧出站行删完之后再启动同 key 档案，必须重新创建完整的引用与绑定，
    /// 而不是复用已被删除的行或留下空绑定。
    #[test]
    fn a_start_after_the_zero_ref_row_was_swept_recreates_the_reference() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            seed_profile(&pool, "old").await;
            seed_runtime(&pool, "old", "running", Some("out:shared")).await;
            seed_outbound(&pool, "out:shared", 1).await;
            release_proxy_bindings(&pool, "old").await.expect("release");
            assert!(
                delete_zero_ref_outbound(&pool, "out:shared")
                    .await
                    .expect("sweep")
            );
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                None,
                "the zero-reference row is gone before the start"
            );

            seed_profile(&pool, "new").await;
            let mut start = pool.begin().await.expect("start transaction");
            seed_runtime_in(&mut start, "new", "running", "out:shared").await;
            acquire_proxy_outbound_in(&mut start, "out:shared")
                .await
                .expect("acquire");
            start.commit().await.expect("commit start");

            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(1),
                "the start recreates the outbound row"
            );
            let bindings = row_bindings(&pool, "new").await;
            assert_eq!(bindings.port, Some(34567));
            assert_eq!(bindings.inbound_tag.as_deref(), Some("rt:new:in"));
            assert_eq!(bindings.outbound_key.as_deref(), Some("out:shared"));
            assert_eq!(bindings.rule_tag.as_deref(), Some("rt:new:rule"));
            assert_eq!(
                zero_ref_outbound_keys(&pool).await.unwrap(),
                Vec::<String>::new(),
                "no zero-reference orphan is left behind"
            );
        });
    }

    // VER-PROXY-022
    /// 清理未完成（`stopping`）时只写观测状态：不递减、不清空四个绑定，
    /// 端口租约与引用留给下一次重试。
    #[test]
    fn a_non_terminal_stop_keeps_the_bindings_and_the_reference() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            seed_profile(&pool, "p1").await;
            seed_runtime(&pool, "p1", "running", Some("out:shared")).await;
            seed_outbound(&pool, "out:shared", 1).await;
            let snapshot = RuntimeSnapshot {
                runtime_id: "rt-p1".into(),
                profile_id: "p1".into(),
                state: RuntimeState::Stopping,
                mode: mien_core::domain::profile::ProfileMode::Headful,
                isolation: Isolation::Unknown,
                direct: false,
                reduced_assurance: true,
                ua_scope: None,
                pid: Some(1),
                pgid: Some(1),
                cdp_port: None,
                proxy_port: Some(34567),
                exit_code: None,
                error_code: None,
            };
            crate::profiles::persist_stopped(&pool, "p1", &snapshot)
                .await
                .expect("persist stopping");

            let state: String =
                sqlx::query_scalar("SELECT state FROM runtimes WHERE profile_id='p1'")
                    .fetch_one(&pool)
                    .await
                    .expect("state");
            assert_eq!(state, "stopping");
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(1),
                "an unfinished cleanup must not decrement"
            );
            let bindings = row_bindings(&pool, "p1").await;
            assert_eq!(bindings.port, Some(34567), "the port lease is kept");
            assert_eq!(bindings.inbound_tag.as_deref(), Some("rt:p1:in"));
            assert_eq!(bindings.outbound_key.as_deref(), Some("out:shared"));
            assert_eq!(bindings.rule_tag.as_deref(), Some("rt:p1:rule"));
        });
    }

    /// VER-RUNTIME-011：终态行只清空、不递减；残留的终态行不会抬高计数。
    #[test]
    fn a_terminal_row_is_cleared_but_never_decrements() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            seed_profile(&pool, "live").await;
            seed_profile(&pool, "leftover").await;
            seed_profile(&pool, "direct").await;
            seed_runtime(&pool, "live", "running", Some("out:shared")).await;
            // 历史/迁移残留：终态行仍带着 key，但计数只统计非终态行。
            seed_runtime(&pool, "leftover", "stopped", Some("out:shared")).await;
            // 非终态但没有 key 的直连运行时：不带 key 的行不得计入引用。
            seed_runtime(&pool, "direct", "running", None).await;
            seed_outbound(&pool, "out:shared", 1).await;

            let release = release_proxy_bindings(&pool, "leftover")
                .await
                .expect("release");
            assert!(!release.decremented, "terminal rows never decrement");
            assert!(row_bindings(&pool, "leftover").await.is_empty());
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(1)
            );

            // 不变量：ref_count 等于持有该 key 的非终态行数。
            let non_terminal: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM runtimes WHERE proxy_outbound_key=?1 \
                 AND state NOT IN ('stopped','crashed','failed')",
            )
            .bind("out:shared")
            .fetch_one(&pool)
            .await
            .expect("count");
            assert_eq!(non_terminal, 1);
            let keyed_non_terminal: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM runtimes WHERE proxy_outbound_key IS NOT NULL \
                 AND state NOT IN ('stopped','crashed','failed')",
            )
            .fetch_one(&pool)
            .await
            .expect("keyed count");
            assert_eq!(
                keyed_non_terminal, 1,
                "a keyless non-terminal row must not be counted"
            );
            assert_eq!(
                outbound_ref_count(&pool, "out:shared").await.unwrap(),
                Some(non_terminal),
                "a terminal row left behind must not inflate the refcount"
            );
        });
    }

    /// 计数与行不一致时回滚：绑定保留，供下一次修复而不是静默丢失。
    #[test]
    fn a_missing_outbound_row_rolls_the_release_back() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            seed_profile(&pool, "p1").await;
            seed_runtime(&pool, "p1", "running", Some("out:missing")).await;

            let error = release_proxy_bindings(&pool, "p1")
                .await
                .expect_err("must fail closed");
            assert_eq!(error.code, ErrorCode::ProxyOutboundRefcountMismatch);
            assert_eq!(
                row_bindings(&pool, "p1").await.outbound_key.as_deref(),
                Some("out:missing"),
                "a failed transaction must keep the bindings"
            );
        });
    }

    /// 获取侧按 key 累加；零引用行在真正归零后可删除，重新获取会重建。
    #[test]
    fn acquire_and_zero_ref_cleanup_round_trip() {
        let rt = runtime();
        let (_dir, pool) = pool();
        rt.block_on(async {
            let mut transaction = pool.begin().await.expect("tx");
            acquire_proxy_outbound_in(&mut transaction, "out:key")
                .await
                .expect("acquire");
            acquire_proxy_outbound_in(&mut transaction, "out:key")
                .await
                .expect("acquire");
            transaction.commit().await.expect("commit");
            assert_eq!(outbound_ref_count(&pool, "out:key").await.unwrap(), Some(2));

            seed_profile(&pool, "p1").await;
            seed_runtime(&pool, "p1", "running", Some("out:key")).await;
            release_proxy_bindings(&pool, "p1").await.expect("release");
            assert_eq!(outbound_ref_count(&pool, "out:key").await.unwrap(), Some(1));
            assert!(!delete_zero_ref_outbound(&pool, "out:key").await.unwrap());

            seed_profile(&pool, "p2").await;
            seed_runtime(&pool, "p2", "running", Some("out:key")).await;
            release_proxy_bindings(&pool, "p2").await.expect("release");
            assert_eq!(
                zero_ref_outbound_keys(&pool).await.unwrap(),
                vec!["out:key"]
            );
            assert!(delete_zero_ref_outbound(&pool, "out:key").await.unwrap());
            assert_eq!(outbound_ref_count(&pool, "out:key").await.unwrap(), None);
        });
    }
}
