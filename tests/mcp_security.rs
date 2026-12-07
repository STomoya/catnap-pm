mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::mcp::*;
use serde_json::json;
use tower::ServiceExt;

async fn status(r: &axum::Router, req: Request<Body>) -> StatusCode {
    r.clone().oneshot(req).await.unwrap().status()
}

fn healthz(host: &str) -> Request<Body> {
    Request::get("/healthz")
        .header("host", host)
        .body(Body::empty())
        .unwrap()
}

fn list_call(token: &str, extra: &[(&str, &str)]) -> Request<Body> {
    let mut headers = vec![
        ("mcp-protocol-version", NEW),
        ("mcp-method", "tools/call"),
        ("mcp-name", "list_projects"),
    ];
    headers.extend_from_slice(extra);
    post(
        Some(token),
        &headers,
        tool_body("list_projects", json!({}), true),
    )
}

#[tokio::test]
async fn foreign_host_421() {
    let (_d, _s, r, t) = app().await;
    assert_eq!(
        status(&r, healthz("evil.example")).await,
        StatusCode::MISDIRECTED_REQUEST
    );
    let mut req = list_call(&t, &[]);
    req.headers_mut()
        .insert("host", "evil.example".parse().unwrap());
    assert_eq!(status(&r, req).await, StatusCode::MISDIRECTED_REQUEST);
}

#[tokio::test]
async fn missing_host_421() {
    let (_d, _s, r, _t) = app().await;
    let req = Request::get("/healthz").body(Body::empty()).unwrap();
    assert_eq!(status(&r, req).await, StatusCode::MISDIRECTED_REQUEST);
}

#[tokio::test]
async fn allowed_host_with_port_ok() {
    let (_d, _s, r, t) = app().await;
    assert_eq!(status(&r, healthz("LocalHost:8787")).await, StatusCode::OK);
    let mut req = list_call(&t, &[]);
    req.headers_mut()
        .insert("host", "localhost:8787".parse().unwrap());
    assert_eq!(status(&r, req).await, StatusCode::OK);
}

#[tokio::test]
async fn foreign_origin_403() {
    let (_d, _s, r, t) = app().await;
    let req = list_call(&t, &[("origin", "http://evil.example")]);
    assert_eq!(status(&r, req).await, StatusCode::FORBIDDEN);
    let req = list_call(&t, &[("origin", "null")]);
    assert_eq!(status(&r, req).await, StatusCode::FORBIDDEN);
    let req = list_call(&t, &[("origin", "http://localhost:8787")]);
    assert_eq!(status(&r, req).await, StatusCode::OK);
}

#[tokio::test]
async fn body_over_limit_413() {
    let (_d, _s, r, t) = app_with(|c| c.server.max_body_bytes = 1024).await;
    let body = format!("{{\"pad\":\"{}\"}}", "a".repeat(1100)).into_bytes();
    let req = post_raw(Some(&t), &[("mcp-protocol-version", OLD)], body);
    assert_eq!(status(&r, req).await, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn token_failures_rate_limited() {
    let (_d, _s, r, t) = app_with(|c| c.auth.token_failures_per_minute = 10).await;
    let bad = "catnap_notarealtokenatallnotarealtokenatallxxxxx";
    for i in 0..10 {
        assert_eq!(
            status(&r, list_call(bad, &[])).await,
            StatusCode::UNAUTHORIZED,
            "try {i}"
        );
    }
    let resp = r.clone().oneshot(list_call(bad, &[])).await.unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp.headers().get("retry-after").is_some());
    assert_eq!(status(&r, list_call(&t, &[])).await, StatusCode::OK);
}
