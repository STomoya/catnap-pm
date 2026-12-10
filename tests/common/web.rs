#![allow(dead_code)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, Response};
use catnap::config::Config;
use catnap::core::store::Store;
use tempfile::TempDir;
use tower::ServiceExt;

pub struct Web {
    pub dir: TempDir,
    pub store: Store,
    pub cfg: Config,
    pub router: Router,
}

pub async fn app() -> Web {
    app_with(|_| {}).await
}

pub async fn app_with(tweak: impl FnOnce(&mut Config)) -> Web {
    let dir = TempDir::new().unwrap();
    let mut cfg = super::mcp::config(&dir, &[]);
    tweak(&mut cfg);
    let store = Store::open(&cfg.db_path(), super::opts()).unwrap();
    let router = catnap::web::router(store.clone(), &cfg).unwrap();
    Web {
        dir,
        store,
        cfg,
        router,
    }
}

/// A web app whose GitHub client talks to `github_url` with a token.
pub async fn app_with_github(github_url: &str) -> Web {
    let dir = TempDir::new().unwrap();
    let cfg = super::mcp::config(&dir, &[]);
    let store = Store::open(&cfg.db_path(), super::opts()).unwrap();
    let gh = catnap::github::Client::new(github_url, Some("t0k".into())).unwrap();
    let syncer = std::sync::Arc::new(catnap::github::Syncer::new(store.clone(), gh, &cfg.github));
    let router = catnap::web::router_with(store.clone(), &cfg, syncer).unwrap();
    Web {
        dir,
        store,
        cfg,
        router,
    }
}

pub async fn send(app: &Web, req: Request<Body>) -> Response<Body> {
    app.router.clone().oneshot(req).await.unwrap()
}

pub fn req(method: &str, path: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
}

pub async fn get(app: &Web, path: &str) -> Response<Body> {
    send(app, req("GET", path).body(Body::empty()).unwrap()).await
}

pub async fn body(res: Response<Body>) -> String {
    String::from_utf8(to_bytes(res.into_body(), 16 << 20).await.unwrap().to_vec()).unwrap()
}

pub fn header<'a>(res: &'a Response<Body>, name: &str) -> &'a str {
    res.headers()
        .get(name)
        .map(|v| v.to_str().unwrap())
        .unwrap_or("")
}

pub const PASSWORD: &str = "correct horse battery";

/// Sets the owner's password and logs in; returns the cookie header value and the CSRF token.
pub async fn login(app: &Web) -> Auth {
    catnap::core::auth::set_password(
        &app.store,
        1,
        catnap::core::auth::hash_password(PASSWORD).unwrap(),
    )
    .await
    .unwrap();
    let res = send(
        app,
        req("POST", "/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "password={}",
                PASSWORD.replace(' ', "+")
            )))
            .unwrap(),
    )
    .await;
    assert_eq!(
        res.status(),
        axum::http::StatusCode::SEE_OTHER,
        "login failed"
    );
    let token = cookie_value(&res, "catnap_session").expect("session cookie");
    Auth {
        cookie: format!("catnap_session={token}"),
        csrf: catnap::core::sessions::csrf_token(&token),
    }
}

#[derive(Clone)]
pub struct Auth {
    pub cookie: String,
    pub csrf: String,
}

pub fn cookie_value(res: &Response<Body>, name: &str) -> Option<String> {
    res.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| c.strip_prefix(&format!("{name}=")))
        .map(|rest| rest.split(';').next().unwrap_or("").to_string())
}

pub fn set_cookie<'a>(res: &'a Response<Body>, name: &str) -> &'a str {
    res.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|c| c.starts_with(&format!("{name}=")))
        .unwrap_or("")
}

pub async fn get_as(app: &Web, path: &str, auth: &Auth) -> Response<Body> {
    send(
        app,
        req("GET", path)
            .header("cookie", &auth.cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

pub async fn htmx_get(app: &Web, path: &str, auth: &Auth) -> Response<Body> {
    send(
        app,
        req("GET", path)
            .header("cookie", &auth.cookie)
            .header("hx-request", "true")
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

fn form_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A form POST with the CSRF header, as htmx sends it.
pub async fn post_form(
    app: &Web,
    path: &str,
    fields: &[(&str, &str)],
    auth: &Auth,
) -> Response<Body> {
    send_form(app, "POST", path, fields, auth).await
}

pub async fn send_form(
    app: &Web,
    method: &str,
    path: &str,
    fields: &[(&str, &str)],
    auth: &Auth,
) -> Response<Body> {
    send(
        app,
        req(method, path)
            .header("cookie", &auth.cookie)
            .header("x-csrf-token", &auth.csrf)
            .header("hx-request", "true")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form_body(fields)))
            .unwrap(),
    )
    .await
}

/// A JSON request with the CSRF header, as app.js sends it.
pub async fn send_json(
    app: &Web,
    method: &str,
    path: &str,
    json: &serde_json::Value,
    auth: &Auth,
) -> Response<Body> {
    send(
        app,
        req(method, path)
            .header("cookie", &auth.cookie)
            .header("x-csrf-token", &auth.csrf)
            .header("content-type", "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
    )
    .await
}

/// Captures tracing output written while `f` runs on this thread.
pub struct LogCapture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl LogCapture {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[derive(Clone)]
struct CaptureWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CaptureWriter {
    type Writer = CaptureWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

pub fn capture_logs() -> (LogCapture, tracing::subscriber::DefaultGuard) {
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(CaptureWriter(buf.clone()))
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(sub);
    (LogCapture(buf), guard)
}
