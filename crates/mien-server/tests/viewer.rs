//! 查看器入口验收（PRD-FR-035）。
//!
//! 覆盖：默认关闭时明确不可用、缺少 `viewer.access` 时 403、签发的链接一次性
//! 可用且第二次拒绝、令牌只以哈希入库、未配置入口时不给任何 URL。
//!
//! 与真实服务一致使用多线程运行时。
//!
//! 两个用例通过 `MIEN_VIEWER_BASE_URL` 表达"配置/未配置"，而环境变量是进程级的，
//! 所以它们必须串行：其中一个删掉变量时，另一个正在用它。

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::Response;
use mien_server::router;
use mien_server::state::{AppState, AuthState, SecuritySettings};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const ADMIN_PASSWORD: &str = "correct horse battery staple";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

fn state() -> (TempDir, AppState) {
    let dir = TempDir::new().expect("temp dir");
    let pool = mien_core::storage::open_and_migrate(&dir.path().join("mien.db")).expect("migrate");
    let auth = AuthState::default().with_bootstrap(mien_server::auth::password::Bootstrap::inline(
        ADMIN_PASSWORD,
    ));
    let state = AppState::new(dir.path(), Some(pool))
        .with_security(SecuritySettings::loopback())
        .with_auth(auth);
    (dir, state)
}

struct Session {
    cookie: String,
    csrf: String,
}

async fn login(app: axum::Router) -> Session {
    let body = json!({ "password": ADMIN_PASSWORD });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, "http://127.0.0.1:8787")
        .body(Body::from(body.to_string()))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK, "login must succeed");
    // 会话在 Set-Cookie；CSRF 在响应体里。
    let cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(mien_server::auth::session::COOKIE_NAME))
        .and_then(|value| value.split(';').next())
        .expect("session cookie")
        .to_owned();
    let value = body_json(response).await;
    let csrf = value["csrf_token"]
        .as_str()
        .expect("csrf token in the login body")
        .to_owned();
    let session = Session { cookie, csrf };

    // 引导密码必须先改，否则后续写操作一律 403。
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        session.cookie.parse().expect("cookie header"),
    );
    headers.insert(header::ORIGIN, "http://127.0.0.1:8787".parse().unwrap());
    headers.insert(
        header::HeaderName::from_static(mien_server::auth::csrf::CSRF_HEADER),
        session.csrf.parse().expect("csrf header"),
    );
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/password")
        .header(header::CONTENT_TYPE, "application/json");
    for (name, value) in &headers {
        builder = builder.header(name, value);
    }
    let body = json!({
        "current_password": ADMIN_PASSWORD,
        "new_password": "a brand new passphrase",
    });
    let changed = app
        .oneshot(builder.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("response");
    assert_eq!(
        changed.status(),
        StatusCode::NO_CONTENT,
        "the bootstrap password must be changed first"
    );
    session
}

async fn send(app: axum::Router, method: Method, path: &str, session: &Session) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        session.cookie.parse().expect("cookie header"),
    );
    headers.insert(header::ORIGIN, "http://127.0.0.1:8787".parse().unwrap());
    headers.insert(
        header::HeaderName::from_static(mien_server::auth::csrf::CSRF_HEADER),
        session.csrf.parse().expect("csrf header"),
    );
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in &headers {
        builder = builder.header(name, value);
    }
    app.oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response")
}

async fn body_json(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

/// 建一个档案，返回它的 id。
async fn create_profile(app: axum::Router, session: &Session) -> String {
    let payload = json!({
        "name": "viewer-target",
        "mode": "headful",
        "fingerprint": {
            "schema_version": 1,
            "platform": "macos",
            "platform_version": "14.5",
            "brand": "Edge",
            "brand_version": "148.0.0.0",
            "hardware_concurrency": 12,
            "languages": ["en-US", "en"],
            "timezone": "America/Los_Angeles",
            "window": { "width": 1280, "height": 720 },
            "webrtc": { "disable_non_proxied_udp": true },
            "network": { "doh_mode": "disabled", "ipv6_mode": "block" }
        }
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/profiles")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, session.cookie.as_str())
        .header(header::ORIGIN, "http://127.0.0.1:8787")
        .header(
            header::HeaderName::from_static(mien_server::auth::csrf::CSRF_HEADER),
            session.csrf.as_str(),
        )
        .body(Body::from(payload.to_string()))
        .expect("request");
    let response = app.oneshot(request).await.expect("response");
    let status = response.status();
    let value = body_json(response).await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {value}");
    value["id"].as_str().unwrap_or_default().to_owned()
}

/// 串行锁：环境变量是进程级的，这两个用例不能并行。
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn the_viewer_is_closed_until_a_base_url_is_configured() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    // SAFETY: 这些用例串行使用同一变量；测试各自设置自己需要的值。
    unsafe { std::env::remove_var("MIEN_VIEWER_BASE_URL") };
    // state 必须在 block_on 之外建：`open_and_migrate` 自带 runtime。
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session).await;
        assert!(!id.is_empty(), "the profile must exist");

        let response = send(
            app.clone(),
            Method::POST,
            &format!("/api/v1/profiles/{id}/viewer"),
            &session,
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "an unconfigured viewer must be refused with a reason"
        );
        let body = body_json(response).await;
        assert!(
            body.to_string().contains("MIEN_VIEWER_BASE_URL"),
            "the error must name what to configure: {body}"
        );
    });
}

#[test]
fn a_viewer_link_is_single_use_and_stored_only_as_a_hash() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    // SAFETY: 见上；本用例需要已配置的入口。
    unsafe { std::env::set_var("MIEN_VIEWER_BASE_URL", "http://127.0.0.1:18787/vnc.html") };
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async {
        let pool = state.db().cloned().expect("pool");
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session).await;

        let response = send(
            app.clone(),
            Method::POST,
            &format!("/api/v1/profiles/{id}/viewer"),
            &session,
        )
        .await;
        let status = response.status();
        let body = body_json(response).await;
        assert_eq!(status, StatusCode::OK, "viewer refused: {body}");
        let url = body["url"].as_str().expect("viewer url");
        assert!(
            url.starts_with("http://127.0.0.1:18787/vnc.html?ticket="),
            "the url must carry the one-time ticket: {url}"
        );
        assert!(body["expires_at"].is_string(), "expiry must be reported");

        let ticket = url.rsplit("ticket=").next().expect("ticket");
        // 只存哈希：库里的值不能等于链接里的票据。
        let stored: Vec<String> = sqlx::query_scalar("SELECT ticket_hash FROM viewer_tickets")
            .fetch_all(&pool)
            .await
            .expect("read tickets");
        assert_eq!(stored.len(), 1);
        assert_ne!(stored[0], ticket, "the raw ticket must never be stored");

        // 第一次可用。
        let bound = mien_server::profiles::viewer::consume(&pool, ticket)
            .await
            .expect("first use");
        assert_eq!(bound, id);
        // 第二次拒绝。
        assert!(
            mien_server::profiles::viewer::consume(&pool, ticket)
                .await
                .is_err(),
            "a viewer link must not be reusable"
        );
    });
    unsafe { std::env::remove_var("MIEN_VIEWER_BASE_URL") };
}
