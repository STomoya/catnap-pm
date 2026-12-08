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
