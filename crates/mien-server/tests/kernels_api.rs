//! `/api/v1/kernels*` 契约：列出已装内核与切换新档案默认内核。
//!
//! 只覆盖契约声明的两件事：`GET /api/v1/kernels` 按安装记录返回清单字段，
//! `POST /api/v1/kernels/{version}/activate` 切换同平台默认内核。切换必须
//! 只影响"新档案默认值"——已有档案绑定由 `migrate-kernel` 单独负责，这里
//! 不碰，否则 `activate` 会变成隐式迁移。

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

/// 当前测试宿主平台三元组；与端点使用的判定必须一致。
fn platform() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(target_os = "macos") {
        "macos-x86_64"
    } else {
        "linux-x86_64"
    }
}

/// 用真实清单登记安装，保证响应字段来自 `manifest_json` 而非硬编码。
async fn seed(state: &AppState, version: &str, active: bool) {
    let manifest =
        mien_core::fingerprint::capability::CapabilityManifest::pinned().expect("pinned manifest");
    let record = mien_core::kernel::installs::KernelInstallRecord {
        version: version.to_owned(),
        platform: platform().to_owned(),
        path: format!("/tmp/kernels/{version}/Chromium"),
        asset_sha256: "a".repeat(64),
        binary_sha256: Some("b".repeat(64)),
        manifest_json: serde_json::to_string(&manifest).expect("manifest json"),
        active,
        installed_at: "2026-12-02T00:00:00Z".to_owned(),
    };
    mien_core::kernel::installs::record(state.db().expect("pool"), &record)
        .await
        .expect("seed install");
}

async fn list(app: axum::Router, session: &Session) -> Response {
    Call::new(Method::GET, "/api/v1/kernels")
        .cookie(session)
        .send(app)
        .await
}

async fn activate(app: axum::Router, session: &Session, version: &str) -> Response {
    Call::new(Method::POST, &format!("/api/v1/kernels/{version}/activate"))
        .cookie(session)
        .csrf(session)
        .origin()
        .send(app)
        .await
}

async fn active_versions(app: axum::Router, session: &Session) -> Vec<String> {
    let response = list(app, session).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    body.as_array()
        .expect("array")
        .iter()
        .filter(|entry| entry["active"].as_bool().unwrap_or(false))
        .map(|entry| entry["version"].as_str().expect("version").to_owned())
        .collect()
}

#[test]
fn the_list_exposes_manifest_fields_instead_of_a_bare_version() {
    let (_dir, state) = state();
    runtime().block_on(async move {
        seed(&state, "148.0.7778.215", true).await;
        let app = router(state);
        let session = login(app.clone()).await;
        let response = list(app, &session).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        let rows = body.as_array().expect("array");
        assert_eq!(rows.len(), 1, "{body}");
        let row = &rows[0];
        assert_eq!(row["version"], "148.0.7778.215");
        assert_eq!(row["platform"], platform());
        assert_eq!(row["active"], true);
        // 清单字段必须原样透出，UI-012 依赖它们解释"该装什么"。
        assert!(
            row["flags"]
                .as_object()
                .is_some_and(|flags| !flags.is_empty())
        );
        assert!(row["headless_chrome_ua_patch"].is_boolean());
        let expected_sandbox = AppState::manifest().expect("manifest").sandbox_kind.clone();
        assert_eq!(row["sandbox_kind"], expected_sandbox.as_str());
        assert_eq!(row["network_controls"]["ipv6_mode"], "block");
        assert_eq!(row["binary_sha256"], "b".repeat(64));
    });
}

// PRD-FR-052
#[test]
fn activation_moves_the_default_and_keeps_exactly_one_active() {
    let (_dir, state) = state();
    runtime().block_on(async move {
        seed(&state, "148.0.7778.215", true).await;
        seed(&state, "149.0.0.1", false).await;
        let app = router(state);
        let session = login(app.clone()).await;
        assert_eq!(
            active_versions(app.clone(), &session).await,
            vec!["148.0.7778.215".to_owned()],
            "exactly one default before activation"
        );

        let response = activate(app.clone(), &session, "149.0.0.1").await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "activate");
        assert_eq!(
            active_versions(app.clone(), &session).await,
            vec!["149.0.0.1".to_owned()],
            "the new version replaces the old default"
        );

        // 再次激活同一版本是幂等的，不会出现两条 active。
        let again = activate(app.clone(), &session, "149.0.0.1").await;
        assert_eq!(again.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            active_versions(app, &session).await,
            vec!["149.0.0.1".to_owned()]
        );
    });
}

#[test]
fn activating_an_uninstalled_version_is_a_404_and_changes_nothing() {
    let (_dir, state) = state();
    runtime().block_on(async move {
        seed(&state, "148.0.7778.215", true).await;
        let app = router(state);
        let session = login(app.clone()).await;
        let response = activate(app.clone(), &session, "999.0.0.0").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert_eq!(body["code"], "KERNEL_VERSION_NOT_FOUND");
        assert_eq!(
            active_versions(app, &session).await,
            vec!["148.0.7778.215".to_owned()],
            "a failed activation must not clear the current default"
        );
    });
}

#[test]
fn activation_requires_the_csrf_token() {
    let (_dir, state) = state();
    runtime().block_on(async move {
        seed(&state, "148.0.7778.215", true).await;
        seed(&state, "149.0.0.1", false).await;
        let app = router(state);
        let session = login(app.clone()).await;
        let response = Call::new(Method::POST, "/api/v1/kernels/149.0.0.1/activate")
            .cookie(&session)
            .origin()
            .send(app.clone())
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "csrf required");
        assert_eq!(
            active_versions(app, &session).await,
            vec!["148.0.7778.215".to_owned()]
        );
    });
}
