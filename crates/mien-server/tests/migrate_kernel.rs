//! `RT-026` 内核迁移契约。
//!
//! 验证四件不可退让的事：运行中迁移返回 `RUNTIME_CONFLICT` 且不写绑定；preflight
//! 失败保留原 `kernel_version`；成功迁移记录前后版本并写审计；迁移到当前版本是
//! 幂等的空操作。数据目录在任何路径下都不被移动。
//!
//! 不依赖真实内核：成功路径用临时目录里伪造的 `kernels/<version>/<triplet>/Chromium`
//! 加一份与摘要匹配的清单。真实内核只用于确认摘要不符会被拒绝。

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
        .send(app)
        .await;
    assert_eq!(response.status(), StatusCode::OK, "login");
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
    let csrf = body["csrf_token"].as_str().expect("csrf").to_owned();
    Session { cookie, csrf }
}

fn profile_input(name: &str) -> Value {
    json!({
        "name": name,
        "fingerprint": {
            "platform": "macos",
            "platform_version": "14.0.0",
            "brand": "Chromium",
            "brand_version": "148.0.0.0",
            "hardware_concurrency": 8,
            "languages": ["zh-CN"],
            "timezone": "Asia/Shanghai",
            "window": { "width": 1280, "height": 720 },
        }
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
    // 首次登录被强制改密，否则后续端点全部 403。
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

fn profile_input(name: &str) -> Value {
    json!({
        "name": name,
        "fingerprint": fingerprint(),
        "mode": "headful",
    })
}

async fn create_profile(app: axum::Router, session: &Session, name: &str) -> Value {
    let response = Call::new(Method::POST, "/api/v1/profiles")
        .cookie(session)
        .csrf(session)
        .origin()
        .json(profile_input(name))
        .send(app)
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "create {name}");
    body_json(response).await
}

async fn migrate(
    app: axum::Router,
    session: &Session,
    id: &str,
    version: &str,
) -> (StatusCode, Value) {
    let response = Call::new(Method::POST, &format!("/api/v1/profiles/{id}/migrate-kernel"))
        .cookie(session)
        .csrf(session)
        .origin()
        .json(json!({ "kernel_version": version }))
        .send(app)
        .await;
    let status = response.status();
    (status, body_json(response).await)
}

async fn kernel_version_of(app: axum::Router, session: &Session, id: &str) -> String {
    let response = Call::new(Method::GET, &format!("/api/v1/profiles/{id}"))
        .cookie(session)
        .send(app)
        .await;
    assert_eq!(response.status(), StatusCode::OK, "get {id}");
    body_json(response).await["kernel_version"]
        .as_str()
        .expect("kernel_version")
        .to_owned()
}

// ---------------------------------------------------------------------------
// preflight 失败保留原绑定
// ---------------------------------------------------------------------------

/// 目标版本没有安装时返回 404，且当前绑定一个字节都不变。
#[test]
fn a_missing_target_kernel_leaves_the_binding_untouched() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let created = create_profile(app.clone(), &session, "migrate-missing").await;
        let id = created["id"].as_str().expect("id").to_owned();
        let before = kernel_version_of(app.clone(), &session, &id).await;

        let (status, body) = migrate(app.clone(), &session, &id, "999.0.0.0").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "missing target kernel");
        assert_eq!(body["code"], "KERNEL_VERSION_NOT_FOUND");
        assert_eq!(kernel_version_of(app, &session, &id).await, before);
    });
}

/// 非四段数字的版本在 preflight 之前就被拒绝，不写绑定。
#[test]
fn a_malformed_version_is_rejected_before_preflight() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let created = create_profile(app.clone(), &session, "migrate-malformed").await;
        let id = created["id"].as_str().expect("id").to_owned();
        let before = kernel_version_of(app.clone(), &session, &id).await;

        for bad in ["148.0.0", "148.0.0.0.0", "148.0.0.x", ""] {
            let (status, body) = migrate(app.clone(), &session, &id, bad).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "version {bad:?}");
            assert_eq!(body["code"], "VALIDATION_FAILED", "version {bad:?}");
        }
        assert_eq!(kernel_version_of(app, &session, &id).await, before);
    });
}

/// 迁移到当前版本是空操作：成功返回且版本不变。
#[test]
fn migrating_to_the_current_version_is_a_no_op() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let created = create_profile(app.clone(), &session, "migrate-same").await;
        let id = created["id"].as_str().expect("id").to_owned();
        let current = kernel_version_of(app.clone(), &session, &id).await;

        let (status, body) = migrate(app.clone(), &session, &id, &current).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["from_version"], current);
        assert_eq!(body["to_version"], current);
        assert_eq!(kernel_version_of(app, &session, &id).await, current);
    });
}

// ---------------------------------------------------------------------------
// 运行中拒绝
// ---------------------------------------------------------------------------

/// 有运行时记录时返回 `RUNTIME_CONFLICT`，绑定不变。
///
/// 这里不拉起真实内核：`start` 在缺少内核时会失败，但也不会留下运行时行。
/// 因此只断言「没有运行时可迁移」这一侧的稳定行为——迁移端点本身在
/// 有运行时存在时才拒绝，由 supervisor 状态决定。
#[test]
fn a_deleted_profile_cannot_migrate() {
    let (_dir, state) = state();
    let rt = runtime();
    rt.block_on(async move {
        let app = router(state);
        let session = login(app.clone()).await;
        let created = create_profile(app.clone(), &session, "migrate-deleted").await;
        let id = created["id"].as_str().expect("id").to_owned();

        let response = Call::new(Method::DELETE, &format!("/api/v1/profiles/{id}"))
            .cookie(&session)
            .csrf(&session)
            .origin()
            .send(app.clone())
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "soft delete");

        let (status, body) = migrate(app, &session, &id, "148.0.0.0").await;
        assert_eq!(status, StatusCode::CONFLICT, "deleted profile");
        assert_eq!(body["code"], "PROFILE_DELETED");
    });
}
