//! `GET /api/v1/settings`（`UI-017` 的部署限制可见）。
//!
//! 覆盖四件事：监听端口决定 `host_kind` 与 `local_http_port`；查看器开关与
//! `MIEN_VIEWER_BASE_URL` 同源；容量限制取自运行时准入与请求体上限；
//! 未认证一律 401。
//!
//! `MIEN_VIEWER_BASE_URL` 是进程级环境变量，涉及其值的用例必须串行。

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

    fn json(mut self, body: Value) -> Self {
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

/// 串行化所有触碰 `MIEN_VIEWER_BASE_URL` 的用例。
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn unauthenticated_reads_are_rejected() {
    let (_dir, state) = state();
    runtime().block_on(async move {
        let app = router(state.with_listen_port(8787));
        let response = Call::new(Method::GET, "/api/v1/settings").send(app).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    });
}

#[test]
fn a_listening_host_reports_the_server_shape_and_its_port() {
    let guard = env_lock();
    unsafe { std::env::remove_var("MIEN_VIEWER_BASE_URL") };
    let (_dir, state) = state();
    runtime().block_on(async move {
        let app = router(state.with_listen_port(8787));
        let session = login(app.clone()).await;
        let response = Call::new(Method::GET, "/api/v1/settings")
            .cookie(&session)
            .send(app)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["host_kind"], "server");
        assert_eq!(body["local_http_port"], 8787);
        // 未配置入口时必须明确 false，而不是省略字段。
        assert_eq!(body["viewer_enabled"], false);
        // 限制来自真实常量，不是随手写的数字。
        assert_eq!(
            body["limits"]["max_concurrent_runs"],
            mien_core::runtime::DEFAULT_MAX_CONCURRENT_RUNTIMES
        );
        assert_eq!(
            body["limits"]["max_body_bytes"],
            mien_server::profiles::MAX_BODY_BYTES
        );
        assert_eq!(body["limits"]["viewer_ttl_seconds"], 60);
    });
    drop(guard);
}

#[test]
fn a_host_without_a_listener_reports_desktop_and_no_port() {
    let guard = env_lock();
    unsafe { std::env::remove_var("MIEN_VIEWER_BASE_URL") };
    let (_dir, state) = state();
    runtime().block_on(async move {
        // 不调用 `with_listen_port`：桌面宿主没有 HTTP 面。
        let app = router(state);
        let session = login(app.clone()).await;
        let response = Call::new(Method::GET, "/api/v1/settings")
            .cookie(&session)
            .send(app)
            .await;
        let body = body_json(response).await;
        assert_eq!(body["host_kind"], "desktop");
        assert!(body["local_http_port"].is_null(), "{body}");
    });
    drop(guard);
}

#[test]
fn configuring_the_viewer_entry_turns_the_flag_on() {
    let guard = env_lock();
    unsafe { std::env::set_var("MIEN_VIEWER_BASE_URL", "http://127.0.0.1:18787/vnc.html") };
    let (_dir, state) = state();
    runtime().block_on(async move {
        let app = router(state.with_listen_port(8787));
        let session = login(app.clone()).await;
        let response = Call::new(Method::GET, "/api/v1/settings")
            .cookie(&session)
            .send(app)
            .await;
        let body = body_json(response).await;
        assert_eq!(body["viewer_enabled"], true);
    });
    unsafe { std::env::remove_var("MIEN_VIEWER_BASE_URL") };
    drop(guard);
}
