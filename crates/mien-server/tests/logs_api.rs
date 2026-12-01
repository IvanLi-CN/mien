//! `RT-025` 日志尾部端点。
//!
//! 契约要求：有界、脱敏、`limit` 越界 422、未认证 401、档案不存在 404
//! `PROFILE_NOT_FOUND`、档案存在但无日志 404 `RUNTIME_NOT_FOUND`、响应不含
//! 凭据/Cookie/UUID/完整 URL。

use std::future::Future;
use std::pin::Pin;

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
    tokio::runtime::Builder::new_current_thread()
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
        .with_auth(auth)
        .with_allow_direct_egress(true);
    (dir, state)
}

struct Session {
    cookie: String,
    csrf: String,
}

struct Call {
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
}

impl Call {
    fn new(method: Method, path: &str) -> Self {
        Self {
            method,
            path: path.to_owned(),
            headers: HeaderMap::new(),
            body: None,
        }
    }

    fn header(mut self, name: header::HeaderName, value: impl AsRef<str>) -> Self {
        self.headers
            .insert(name, value.as_ref().parse().expect("header value"));
        self
    }

    fn cookie(self, session: &Session) -> Self {
        self.header(
            header::COOKIE,
            format!(
                "{}={}",
                mien_server::auth::session::COOKIE_NAME,
                session.cookie
            ),
        )
    }

    fn csrf(self, session: &Session) -> Self {
        self.header(
            header::HeaderName::from_static(mien_server::auth::csrf::CSRF_HEADER),
            session.csrf.as_str(),
        )
    }

    fn origin(self) -> Self {
        self.header(header::ORIGIN, "http://127.0.0.1:8787")
    }

    fn json(self, body: Value) -> Self {
        self.body = Some(body.to_string().into_bytes());
        self
    }

    async fn send(self, app: axum::Router) -> Response {
        let mut builder = Request::builder().method(self.method).uri(&self.path);
        for (name, value) in &self.headers {
            builder = builder.header(name, value);
        }
        let body = self.body.map_or_else(Body::empty, Body::from);
        app.oneshot(
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .expect("request"),
        )
        .await
        .expect("response")
    }
}

async fn body_json(response: Response) -> Value {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body");
    if bytes.is_empty() {
        return json!({ "status": status.as_u16() });
    }
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        panic!(
            "non-JSON response {status}: {error}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

async fn login(app: axum::Router) -> Session {
    let response = Call::new(Method::POST, "/api/v1/auth/login")
        .origin()
        .json(json!({ "password": ADMIN_PASSWORD }))
        .send(app.clone())
        .await;
    assert_eq!(response.status(), StatusCode::OK, "login must succeed");
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .expect("set-cookie")
        .to_str()
        .expect("cookie")
        .split(';')
        .next()
        .expect("pair")
        .split_once('=')
        .expect("name=value")
        .1
        .to_owned();
    let body = body_json(response).await;
    let csrf = body["csrf_token"].as_str().expect("csrf token").to_owned();
    let session = Session { cookie, csrf };
    let changed = Call::new(Method::POST, "/api/v1/auth/password")
        .cookie(&session)
        .csrf(&session)
        .origin()
        .json(json!({
            "current_password": ADMIN_PASSWORD,
            "new_password": "a brand new passphrase",
        }))
        .send(app)
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT, "password change");
    session
}

fn fingerprint() -> Value {
    json!({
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
        "network": { "doh_mode": "disabled", "ipv6_mode": "block" },
    })
}

async fn create_profile(app: axum::Router, session: &Session, name: &str) -> String {
    let response = Call::new(Method::POST, "/api/v1/profiles")
        .cookie(session)
        .csrf(session)
        .origin()
        .json(json!({
            "name": name,
            "fingerprint": fingerprint(),
            "mode": "headful",
        }))
        .send(app)
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "create {name}");
    body_json(response).await["id"]
        .as_str()
        .expect("id")
        .to_owned()
}

/// 在档案目录里写一份日志：模拟一次已结束的运行时留下的轮转文件。
fn seed_logs(root: &std::path::Path, profile_id: &str, lines: &[&str]) {
    let dir = root.join("profiles").join(profile_id).join("logs");
    std::fs::create_dir_all(&dir).expect("logs dir");
    let mut text = String::new();
    for (index, line) in lines.iter().enumerate() {
        text.push_str(&format!(
            "{{\"ts\":\"2026-01-01T00:00:0{index}Z\",\"stream\":\"stderr\",\"line\":\"{line}\"}}\n"
        ));
    }
    std::fs::write(dir.join("runtime.jsonl"), text).expect("write logs");
}

// ---------------------------------------------------------------------------
// 认证与存在性
// ---------------------------------------------------------------------------

#[test]
fn an_unauthenticated_read_is_401() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session, "logs-auth").await;

        let response = Call::new(Method::GET, &format!("/api/v1/profiles/{id}/logs"))
            .send(app)
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    });
}

#[test]
fn an_unknown_profile_is_404_profile_not_found() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;

        let response = Call::new(
            Method::GET,
            "/api/v1/profiles/01JUNKNOWN0000000000000000/logs",
        )
        .cookie(&session)
        .send(app)
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(response).await["code"], "PROFILE_NOT_FOUND");
    });
}

#[test]
fn a_profile_that_never_ran_is_404_runtime_not_found() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session, "logs-never").await;

        let response = Call::new(Method::GET, &format!("/api/v1/profiles/{id}/logs"))
            .cookie(&session)
            .send(app)
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(response).await["code"], "RUNTIME_NOT_FOUND");
    });
}

// ---------------------------------------------------------------------------
// 有界与参数
// ---------------------------------------------------------------------------

#[test]
fn a_limit_outside_the_range_is_422() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session, "logs-limit").await;

        for bad in ["0", "1001", "abc"] {
            let response = Call::new(
                Method::GET,
                &format!("/api/v1/profiles/{id}/logs?limit={bad}"),
            )
            .cookie(&session)
            .send(app.clone())
            .await;
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "limit {bad}"
            );
        }
    });
}

#[test]
fn an_unknown_query_parameter_is_rejected() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session, "logs-query").await;

        let response = Call::new(Method::GET, &format!("/api/v1/profiles/{id}/logs?tail=10"))
            .cookie(&session)
            .send(app)
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    });
}

#[test]
fn retained_logs_are_returned_newest_last_and_bounded() {
    let (dir, state) = state();
    let root = dir.path().to_path_buf();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session, "logs-tail").await;
        seed_logs(&root, &id, &["first", "second", "third"]);

        let response = Call::new(Method::GET, &format!("/api/v1/profiles/{id}/logs?limit=2"))
            .cookie(&session)
            .send(app)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        let lines = body["lines"].as_array().expect("lines");
        assert_eq!(lines.len(), 2, "limit must bound the response: {body:?}");
        // 尾部保留最近的：最后一条是 third。
        assert!(
            lines[1].as_str().unwrap_or_default().contains("third"),
            "the tail keeps the newest line: {body:?}"
        );
        assert_eq!(body["limit"], 2);
        assert_eq!(body["truncated"], true);
    });
}

#[test]
fn credentials_and_urls_never_reach_the_client() {
    let (dir, state) = state();
    let root = dir.path().to_path_buf();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let id = create_profile(app.clone(), &session, "logs-secrets").await;
        // 写一条带凭据与完整 URL 的日志；端点必须脱敏后再返回。
        seed_logs(
            &root,
            &id,
            &[
                "password=hunter2 cookie=session-abc",
                "opening https://example.test/path?token=abc123",
            ],
        );

        let response = Call::new(Method::GET, &format!("/api/v1/profiles/{id}/logs"))
            .cookie(&session)
            .send(app)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let text = body_json(response).await.to_string();
        for secret in ["hunter2", "session-abc", "abc123"] {
            assert!(
                !text.contains(secret),
                "the log tail leaked `{secret}`: {text}"
            );
        }
    });
}
