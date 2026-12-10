//! 审计事件 REST 验收（T29，`REQ-API-009` 的 `auditList`）。
//!
//! 覆盖游标分页的稳定性（同一毫秒的 `id` 决胜）、页大小上限、五个筛选、
//! 422 校验、`401 -> 403 -> 422` 顺序，以及历史行 `metadata_json` 不是 JSON 时的
//! `{}` 回退。数据直接写入迁移后的 `audit_events`：行的形状与 `record_audit`
//! 生成的一致（ULID 主键、合法 `target`、定宽 UTC `created_at`），只有 metadata
//! 用例刻意写入 `not-json`。

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use mien_core::domain::profile::ProfileId;
use mien_server::router;
use mien_server::state::{AppState, AuthState, SecuritySettings};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::future::Future;
use std::pin::Pin;
use tempfile::TempDir;
use tower::ServiceExt;

const SCOPES: &[&str] = &["audit.read"];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// 迁移后的临时数据根与 Bearer 凭据。
fn state() -> (TempDir, AppState, SqlitePool) {
    let dir = TempDir::new().expect("temp dir");
    let pool = mien_core::storage::open_and_migrate(&dir.path().join("mien.db")).expect("migrate");
    let state = AppState::new(dir.path(), Some(pool.clone()))
        .with_security(SecuritySettings::loopback())
        .with_auth(AuthState::default().with_bearer(Arc::new(Bearer { scopes: SCOPES })));
    (dir, state, pool)
}

struct Bearer {
    scopes: &'static [&'static str],
}

impl mien_server::auth::BearerAuthenticator for Bearer {
    fn authenticate<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<mien_server::auth::BearerIdentity>> + Send + 'a>> {
        let _ = token;
        Box::pin(async move {
            Some(mien_server::auth::BearerIdentity {
                subject: "audit-test".to_owned(),
                scopes: self
                    .scopes
                    .iter()
                    .map(|scope| (*scope).to_owned())
                    .collect(),
            })
        })
    }
}

async fn get(app: axum::Router, path: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(Method::GET).uri(path);
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response: Response = app
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("body");
    let body = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|error| panic!("non-JSON response {status}: {error}"))
    };
    (status, body)
}

/// 与 `record_audit` 相同的列形状；`created_at` 必须是定宽 UTC 文本。
async fn insert_event(
    pool: &SqlitePool,
    event_type: &str,
    profile_id: Option<&str>,
    action: &str,
    created_at: &str,
    metadata_json: &str,
) -> String {
    let id = ProfileId::new().0;
    sqlx::query(
        "INSERT INTO audit_events \
         (id, actor, event_type, profile_id, action, target, result, request_id, metadata_json, created_at) \
         VALUES (?1, 'admin', ?2, ?3, ?4, 'profile', 'success', 'req-audit', ?5, ?6)",
    )
    .bind(&id)
    .bind(event_type)
    .bind(profile_id)
    .bind(action)
    .bind(metadata_json)
    .bind(created_at)
    .execute(pool)
    .await
    .expect("insert audit event");
    id
}

fn utc(millis: i64) -> String {
    mien_core::storage::format_utc_millis(millis)
}

fn base_millis() -> i64 {
    mien_core::storage::parse_rfc3339_millis("2026-01-01T00:00:00Z").expect("base timestamp")
}

/// 逐页收集 id 与 `(created_at, id)` 位置；同时断言页大小与游标推进。
async fn walk(
    app: axum::Router,
    base_path: &str,
    limit: usize,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut ids = Vec::new();
    let mut positions = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut path = format!("{base_path}?limit={limit}");
        if let Some(cursor) = &cursor {
            path.push_str(&format!("&cursor={cursor}"));
        }
        let (status, page) = get(app.clone(), &path, Some("any")).await;
        assert_eq!(status, StatusCode::OK, "page fetch failed: {page}");
        let items = page["items"].as_array().expect("items").clone();
        assert!(
            items.len() <= limit,
            "page of {} exceeds limit {limit}",
            items.len()
        );
        for item in &items {
            ids.push(item["id"].as_str().expect("id").to_owned());
            positions.push((
                item["created_at"].as_str().expect("created_at").to_owned(),
                item["id"].as_str().expect("id").to_owned(),
            ));
        }
        match page["next_cursor"].as_str() {
            Some(next) if !next.is_empty() => cursor = Some(next.to_owned()),
            _ => break,
        }
    }
    (ids, positions)
}

fn assert_unique_and_complete(seen: &[String], expected: &[String]) {
    let mut seen_sorted = seen.to_vec();
    seen_sorted.sort();
    let mut expected_sorted = expected.to_vec();
    expected_sorted.sort();
    assert_eq!(seen_sorted, expected_sorted, "no gaps and no duplicates");
    let unique: std::collections::BTreeSet<_> = seen.iter().collect();
    assert_eq!(unique.len(), seen.len(), "ids must not repeat across pages");
}

fn assert_sorted(positions: &[(String, String)]) {
    for pair in positions.windows(2) {
        let (left, right) = (&pair[0], &pair[1]);
        assert!(
            left > right,
            "stable order created_at DESC, id DESC violated: {left:?} then {right:?}"
        );
    }
}

#[test]
fn empty_table_returns_an_empty_page() {
    let (_dir, state, _pool) = state();
    let app = router(state);
    runtime().block_on(async {
        let (status, body) = get(app, "/api/v1/audit/events", Some("any")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"], json!([]));
        assert!(body["next_cursor"].is_null(), "body: {body}");
    });
}

#[test]
fn cursor_pagination_has_no_duplicates_or_gaps() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        let base = base_millis();
        let mut expected = Vec::new();
        // 250 行、每毫秒两行：覆盖多个毫秒且每组都有同一毫秒的并列行。
        for index in 0..250_u32 {
            let created_at = utc(base + i64::from(index / 2) * 1_000);
            let event_type = if index % 2 == 0 {
                "profile.create"
            } else {
                "profile.start"
            };
            expected
                .push(insert_event(&pool, event_type, None, event_type, &created_at, "{}").await);
        }

        // 上限 200：第一页 200 行，第二页 50 行，逐页 ≤ 200。
        let (seen, positions) = walk(app.clone(), "/api/v1/audit/events", 200).await;
        assert_eq!(seen.len(), 250);
        assert_unique_and_complete(&seen, &expected);
        assert_sorted(&positions);

        // 奇数页大小让并列行跨页，仍无重复、无遗漏。
        let (seen, positions) = walk(app.clone(), "/api/v1/audit/events", 37).await;
        assert_unique_and_complete(&seen, &expected);
        assert_sorted(&positions);

        // 默认页大小是 50。
        let (status, page) = get(app, "/api/v1/audit/events", Some("any")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["items"].as_array().expect("items").len(), 50);
        assert!(page["next_cursor"].is_string());
    });
}

#[test]
fn same_millisecond_events_appear_once_across_pages() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        let created_at = utc(base_millis());
        let first = insert_event(&pool, "profile.create", None, "create", &created_at, "{}").await;
        let second = insert_event(&pool, "profile.create", None, "create", &created_at, "{}").await;

        let (seen, positions) = walk(app, "/api/v1/audit/events", 1).await;
        assert_eq!(seen.len(), 2, "both tied rows must be returned");
        assert_unique_and_complete(&seen, &[first.clone(), second.clone()]);
        assert_sorted(&positions);
        // 同一毫秒按 id 降序，且每行只出现一次。
        let expected_order = if first > second {
            vec![first, second]
        } else {
            vec![second, first]
        };
        assert_eq!(seen, expected_order);
    });
}

#[test]
fn event_type_filter_applies() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        fixture(&pool).await;
        let (status, page) = get(
            app,
            "/api/v1/audit/events?event_type=alpha&limit=200",
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["items"].as_array().expect("items").len(), 2);
        for item in page["items"].as_array().expect("items") {
            assert_eq!(item["event_type"], "alpha");
        }
    });
}

#[test]
fn profile_id_filter_applies() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        let (_, profile_one, _) = fixture(&pool).await;
        let (status, page) = get(
            app,
            &format!("/api/v1/audit/events?profile_id={profile_one}&limit=200"),
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["items"].as_array().expect("items").len(), 2);
        for item in page["items"].as_array().expect("items") {
            assert_eq!(item["profile_id"], profile_one.as_str());
        }
    });
}

#[test]
fn action_filter_applies() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        fixture(&pool).await;
        let (status, page) = get(
            app,
            "/api/v1/audit/events?action=create&limit=200",
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["items"].as_array().expect("items").len(), 2);
        for item in page["items"].as_array().expect("items") {
            assert_eq!(item["action"], "create");
        }
    });
}

#[test]
fn from_and_to_filters_apply() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        let (ids, _, _) = fixture(&pool).await;

        // `from` 接受 RFC3339 偏移；`+08:00` 等价于 UTC 的 00:00:01Z。
        let (status, page) = get(
            app.clone(),
            "/api/v1/audit/events?from=2026-01-01T08:00:01%2B08:00&limit=200",
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = ids_of(&page);
        assert_eq!(seen, vec![ids[3].clone(), ids[2].clone(), ids[1].clone()]);

        let (status, page) = get(
            app,
            "/api/v1/audit/events?to=2026-01-01T00:00:02Z&limit=200",
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = ids_of(&page);
        assert_eq!(seen, vec![ids[2].clone(), ids[1].clone(), ids[0].clone()]);
    });
}

#[test]
fn invalid_queries_are_rejected() {
    let (_dir, state, _pool) = state();
    let app = router(state);
    runtime().block_on(async {
        for (path, field) in [
            (
                "/api/v1/audit/events?from=2026-01-02T00:00:00Z&to=2026-01-01T00:00:00Z",
                "to",
            ),
            ("/api/v1/audit/events?profile_id=nope", "profile_id"),
            ("/api/v1/audit/events?from=not-a-time", "from"),
            ("/api/v1/audit/events?to=yesterday", "to"),
            ("/api/v1/audit/events?foo=1", "foo"),
            (
                "/api/v1/audit/events?event_type=dup&event_type=dup",
                "event_type",
            ),
            ("/api/v1/audit/events?cursor=zzzz", "cursor"),
            ("/api/v1/audit/events?cursor=", "cursor"),
            ("/api/v1/audit/events?cursor=6f6e6c792d612d6b6579", "cursor"),
            // 结构合法但不是本端点发出的 `(created_at, id)`。
            (
                &format!(
                    "/api/v1/audit/events?cursor={}",
                    encode_cursor("2026-01-01T00:00:00Z", &ProfileId::new().0)
                ),
                "cursor",
            ),
            (
                &format!(
                    "/api/v1/audit/events?cursor={}",
                    encode_cursor("2026-01-01T00:00:00.000Z", "not-a-ulid")
                ),
                "cursor",
            ),
        ] {
            let (status, body) = get(app.clone(), path, Some("any")).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
            assert_eq!(body["code"], "VALIDATION_FAILED", "{path}: {body}");
            assert!(
                body["details"]["fields"].get(field).is_some(),
                "{path}: expected field {field} in {body}"
            );
        }

        // 超过上限必须拒绝，并在消息里写明上限值。
        let (status, body) = get(app, "/api/v1/audit/events?limit=201", Some("any")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["code"], "VALIDATION_FAILED");
        assert!(
            body["message"].as_str().expect("message").contains("200"),
            "message must name the 200 cap: {body}"
        );
        assert!(
            body["details"]["fields"]["limit"]
                .as_str()
                .expect("limit reason")
                .contains("200"),
            "details must name the 200 cap: {body}"
        );
    });
}

#[test]
fn authentication_and_scope_precede_validation() {
    let (_dir, state, _pool) = state();
    let anonymous = router(state.clone().with_auth(AuthState::default()));
    runtime().block_on(async {
        // 未认证：即使游标非法也必须是 401。
        let (status, body) = get(anonymous, "/api/v1/audit/events?cursor=zzzz", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(body["code"], "AUTH_REQUIRED");

        // 已认证但缺 audit.read：403 先于 422。
        let reader = router(
            state
                .clone()
                .with_auth(AuthState::default().with_bearer(Arc::new(Bearer {
                    scopes: &["profiles.read"],
                }))),
        );
        let (status, body) = get(
            reader,
            "/api/v1/audit/events?limit=201&cursor=zzzz",
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "FORBIDDEN_SCOPE");

        // 持有 audit.read：进入校验，畸形游标得到 422。
        let (status, body) = get(
            router(state),
            "/api/v1/audit/events?cursor=zzzz",
            Some("any"),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["code"], "VALIDATION_FAILED");
    });
}

#[test]
fn malformed_metadata_reads_as_an_empty_object() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        let created_at = utc(base_millis());
        let id = insert_event(
            &pool,
            "legacy.event",
            None,
            "legacy",
            &created_at,
            "not-json",
        )
        .await;
        let (status, page) = get(app, "/api/v1/audit/events", Some("any")).await;
        assert_eq!(status, StatusCode::OK);
        let items = page["items"].as_array().expect("items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], id.as_str());
        assert_eq!(items[0]["metadata"], json!({}));
    });
}

#[test]
fn every_item_carries_event_type_and_profile_id() {
    let (_dir, state, pool) = state();
    let app = router(state);
    runtime().block_on(async {
        fixture(&pool).await;
        let (status, page) = get(app, "/api/v1/audit/events?limit=200", Some("any")).await;
        assert_eq!(status, StatusCode::OK);
        let items = page["items"].as_array().expect("items");
        assert_eq!(items.len(), 4);
        for item in items {
            let object = item.as_object().expect("item object");
            assert!(
                object.get("event_type").is_some_and(Value::is_string),
                "every item must carry event_type: {item}"
            );
            assert!(
                object.contains_key("profile_id"),
                "every item must carry profile_id (nullable): {item}"
            );
            assert!(
                object.get("action").is_some_and(Value::is_string),
                "action stays for compatibility: {item}"
            );
        }
    });
}

/// 四条固定事件：两个 event_type、两个档案、两个 action、四个时间点。
async fn fixture(pool: &SqlitePool) -> (Vec<String>, String, String) {
    let base = base_millis();
    let profile_one = ProfileId::new().0;
    let profile_two = ProfileId::new().0;
    let ids = vec![
        insert_event(
            pool,
            "alpha",
            Some(&profile_one),
            "create",
            &utc(base),
            r#"{"seed":1}"#,
        )
        .await,
        insert_event(
            pool,
            "beta",
            Some(&profile_one),
            "delete",
            &utc(base + 1_000),
            "{}",
        )
        .await,
        insert_event(pool, "alpha", None, "delete", &utc(base + 2_000), "{}").await,
        insert_event(
            pool,
            "gamma",
            Some(&profile_two),
            "create",
            &utc(base + 3_000),
            "{}",
        )
        .await,
    ];
    (ids, profile_one, profile_two)
}

fn ids_of(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["id"].as_str().expect("id").to_owned())
        .collect()
}

/// 与 `/api/v1/audit/events` 相同的游标编码（hex 的 `key 0x1f id`）。
fn encode_cursor(key: &str, id: &str) -> String {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(key.as_bytes());
    bytes.push(0x1f);
    bytes.extend_from_slice(id.as_bytes());
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
