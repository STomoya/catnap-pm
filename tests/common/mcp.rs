#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use catnap::config::{self, Config};
use catnap::core::auth::{self, Scope};
use catnap::core::store::Store;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

pub const NEW: &str = "2026-07-28";
pub const OLD: &str = "2025-11-25";

pub fn config(dir: &TempDir, extra: &[(&str, &str)]) -> Config {
    let data = dir.path().to_string_lossy().into_owned();
    let extra: Vec<(String, String)> = extra
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let env = move |k: &str| {
        if k == "CATNAP_DATA_DIR" {
            return Some(data.clone());
        }
        extra.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    };
    config::load(None, &env, false).unwrap()
}

pub async fn token(store: &Store, name: &str, scope: Scope) -> String {
    auth::create_token(store, 1, name, scope)
        .await
        .unwrap()
        .plaintext
}

pub async fn app() -> (TempDir, Store, Router, String) {
    app_with(|_| {}).await
}

pub async fn app_with(tweak: impl FnOnce(&mut Config)) -> (TempDir, Store, Router, String) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, &[]);
    tweak(&mut cfg);
    let store = Store::open(&cfg.db_path(), super::opts()).unwrap();
    let t = token(&store, "test", Scope::Write).await;
    let router = catnap::web::router(store.clone(), &cfg).unwrap();
    (dir, store, router, t)
}

/// An MCP app whose GitHub client talks to `github_url` with a token.
pub async fn app_with_github(github_url: &str) -> (TempDir, Store, Router, String) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, &[]);
    let store = Store::open(&cfg.db_path(), super::opts()).unwrap();
    let t = token(&store, "test", Scope::Write).await;
    let gh = catnap::github::Client::new(github_url, Some("t0k".into())).unwrap();
    let syncer = std::sync::Arc::new(catnap::github::Syncer::new(store.clone(), gh, &cfg.github));
    let router = catnap::web::router_with(store.clone(), &cfg, syncer).unwrap();
    (dir, store, router, t)
}

pub fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": NEW,
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

pub fn post(token: Option<&str>, headers: &[(&str, &str)], body: Value) -> Request<Body> {
    post_raw(token, headers, body.to_string().into_bytes())
}

pub fn post_raw(token: Option<&str>, headers: &[(&str, &str)], body: Vec<u8>) -> Request<Body> {
    let mut b = Request::post("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Body::from(body)).unwrap()
}

pub async fn send(
    router: &Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = parse_body(&bytes);
    (status, headers, value)
}

// The SDK may answer with JSON or a single SSE event; both carry one JSON-RPC message.
fn parse_body(bytes: &[u8]) -> Value {
    if bytes.is_empty() {
        return Value::Null;
    }
    if let Ok(v) = serde_json::from_slice(bytes) {
        return v;
    }
    let text = String::from_utf8_lossy(bytes);
    for line in text.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(v) = serde_json::from_str(data.trim())
        {
            return v;
        }
    }
    Value::String(text.into_owned())
}

pub fn tool_body(tool: &str, args: Value, with_meta: bool) -> Value {
    let mut params = json!({"name": tool, "arguments": args});
    if with_meta {
        params["_meta"] = meta();
    }
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params})
}

pub async fn call(router: &Router, token: &str, tool: &str, args: Value) -> (StatusCode, Value) {
    let req = post(
        Some(token),
        &[
            ("mcp-protocol-version", NEW),
            ("mcp-method", "tools/call"),
            ("mcp-name", tool),
        ],
        tool_body(tool, args, true),
    );
    let (s, _, v) = send(router, req).await;
    (s, v)
}

pub async fn call_legacy(
    router: &Router,
    token: &str,
    tool: &str,
    args: Value,
) -> (StatusCode, Value) {
    let req = post(
        Some(token),
        &[("mcp-protocol-version", OLD)],
        tool_body(tool, args, false),
    );
    let (s, _, v) = send(router, req).await;
    (s, v)
}

pub fn tool_ok(resp: &Value) -> Value {
    let r = &resp["result"];
    assert_ne!(r["isError"], json!(true), "expected success: {resp}");
    assert!(r.is_object(), "no result: {resp}");
    r["structuredContent"].clone()
}

pub fn tool_err(resp: &Value) -> Value {
    let r = &resp["result"];
    assert_eq!(r["isError"], json!(true), "expected tool error: {resp}");
    r["structuredContent"].clone()
}
