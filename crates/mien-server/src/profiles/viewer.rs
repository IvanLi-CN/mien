//! 一次性查看器令牌（PRD-FR-035）。
//!
//! 契约 `/api/v1/profiles/{profile_id}/viewer` 返回 `{url, expires_at}`，且明确
//! 写「之后不可复用」。这里只保存票据的 SHA-256，与事件票据同一套语义：库被读
//! 走也不能重放。
//!
//! 默认关闭：`MIEN_VIEWER_BASE_URL` 未配置时端点返回 503，而不是给一个指不到
//! 任何东西的 URL。

use std::time::Duration;

use rand::RngCore;

use sqlx::{Row, SqlitePool};

use mien_core::error::{CoreError, ErrorCode};

/// 查看器令牌有效期。短是刻意的：它只在打开 noVNC 的那一次点击里有效。
pub const VIEWER_TTL: Duration = Duration::from_secs(60);

fn storage() -> CoreError {
    CoreError::Storage
}

fn new_ticket() -> String {
    // 与事件票据同一实现：OsRng 32 字节，十六进制。
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    crate::auth::password::hex(&bytes)
}

fn token_hash(value: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 签发一张一次性查看器令牌。
///
/// # Errors
///
/// 写库失败。
pub async fn issue(
    pool: &SqlitePool,
    profile_id: &str,
    ttl: Duration,
) -> Result<(String, String), CoreError> {
    purge(pool).await?;
    let ticket = new_ticket();
    let expires_at: String = sqlx::query_scalar("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now', ?1)")
        .bind(format!("+{} seconds", ttl.as_secs()))
        .fetch_one(pool)
        .await
        .map_err(|_| storage())?;
    sqlx::query(
        "INSERT INTO viewer_tickets (ticket_hash, profile_id, expires_at, used_at, created_at) \
         VALUES (?1, ?2, ?3, NULL, strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
    )
    .bind(token_hash(&ticket))
    .bind(profile_id)
    .bind(&expires_at)
    .execute(pool)
    .await
    .map_err(|_| storage())?;
    Ok((ticket, expires_at))
}

/// 消费一张令牌：返回它绑定的档案，之后该令牌不可再用。
///
/// # Errors
///
/// 令牌不存在、已用过或已过期时返回 `VIEWER_TICKET_INVALID`。
pub async fn consume(pool: &SqlitePool, ticket: &str) -> Result<String, CoreError> {
    let hash = token_hash(ticket);
    // 单条 UPDATE 完成"标记已用"，返回受害行；并发下只有一个调用能拿到它。
    let row = sqlx::query(
        "UPDATE viewer_tickets SET used_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') \
         WHERE ticket_hash=?1 AND used_at IS NULL AND expires_at > strftime('%Y-%m-%dT%H:%M:%fZ','now') \
         RETURNING profile_id",
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await
    .map_err(|_| storage())?;
    match row {
        Some(row) => Ok(row.get("profile_id")),
        None => Err(CoreError::validation(
            ErrorCode::ViewerTicketInvalid,
            "the viewer link is unknown, already used, or expired",
        )),
    }
}

/// 清理过期与已用的令牌；每次签发前调用，避免表无限增长。
async fn purge(pool: &SqlitePool) -> Result<(), CoreError> {
    sqlx::query(
        "DELETE FROM viewer_tickets WHERE used_at IS NOT NULL \
         OR expires_at <= strftime('%Y-%m-%dT%H:%M:%fZ','now')",
    )
    .execute(pool)
    .await
    .map_err(|_| storage())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mien_core::storage::open_and_migrate;

    fn temp_db() -> (tempfile::TempDir, SqlitePool, tokio::runtime::Runtime) {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = open_and_migrate(&directory.path().join("mien.db")).expect("migrate");
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        (directory, pool, runtime)
    }

    #[test]
    fn a_ticket_works_exactly_once() {
        let (_guard, pool, runtime) = temp_db();
        let (ticket, _) = runtime
            .block_on(issue(&pool, "profile-1", VIEWER_TTL))
            .expect("issue");
        let profile = runtime
            .block_on(consume(&pool, &ticket))
            .expect("first use");
        assert_eq!(profile, "profile-1");
        let error = runtime
            .block_on(consume(&pool, &ticket))
            .expect_err("a viewer link must not be reusable");
        assert_eq!(error.code(), ErrorCode::ViewerTicketInvalid);
    }

    #[test]
    fn an_unknown_ticket_is_refused() {
        let (_guard, pool, runtime) = temp_db();
        let error = runtime
            .block_on(consume(&pool, "not-a-real-ticket"))
            .expect_err("unknown tickets must not pass");
        assert_eq!(error.code(), ErrorCode::ViewerTicketInvalid);
    }

    #[test]
    fn an_expired_ticket_is_refused() {
        let (_guard, pool, runtime) = temp_db();
        let (ticket, _) = runtime
            .block_on(issue(&pool, "profile-1", Duration::from_secs(0)))
            .expect("issue");
        // 立即过期：TTL 为 0 时 expires_at 就是当前时刻。
        assert!(runtime.block_on(consume(&pool, &ticket)).is_err());
    }

    #[test]
    fn the_table_stores_only_hashes() {
        let (_guard, pool, runtime) = temp_db();
        let (ticket, _) = runtime
            .block_on(issue(&pool, "profile-1", VIEWER_TTL))
            .expect("issue");
        let stored: Vec<String> = runtime
            .block_on(sqlx::query_scalar("SELECT ticket_hash FROM viewer_tickets").fetch_all(&pool))
            .expect("read");
        assert_eq!(stored.len(), 1);
        assert_ne!(stored[0], ticket, "the raw ticket must never be stored");
        assert_eq!(stored[0].len(), 64, "a SHA-256 hex digest");
    }
}
