mod common;

use axum::body::Body;
use axum::http::StatusCode;
use common::web::{app, body, get, header, req, send};

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

#[tokio::test]
async fn favicon_is_public_svg_with_cache() {
    let a = app().await;
    let res = get(&a, "/favicon.svg").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(header(&res, "content-type"), "image/svg+xml");
    assert_eq!(header(&res, "cache-control"), "public, max-age=86400");
    let expected = std::fs::read_to_string("branding/favicon.svg").unwrap();
    assert_eq!(body(res).await, expected);
}

#[tokio::test]
async fn logo_is_public() {
    let a = app().await;
    let res = get(&a, "/logo.svg").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(header(&res, "content-type"), "image/svg+xml");
}

#[tokio::test]
async fn static_css_is_public() {
    let a = app().await;
    let res = get(&a, "/static/app.css").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(header(&res, "content-type").starts_with("text/css"));
}

#[tokio::test]
async fn unknown_static_is_404() {
    let a = app().await;
    assert_eq!(
        get(&a, "/static/nope.js").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn static_path_traversal_is_404() {
    let a = app().await;
    for p in [
        "/static/../Cargo.toml",
        "/static/%2e%2e/Cargo.toml",
        "/static/..%2fCargo.toml",
    ] {
        assert_eq!(get(&a, p).await.status(), StatusCode::NOT_FOUND, "{p}");
    }
}

#[tokio::test]
async fn html_responses_carry_csp() {
    let a = app().await;
    let res = get(&a, "/login").await;
    assert_eq!(header(&res, "content-security-policy"), CSP);
    assert_eq!(header(&res, "x-content-type-options"), "nosniff");
    assert_eq!(header(&res, "referrer-policy"), "same-origin");
}

#[tokio::test]
async fn non_html_has_no_csp() {
    let a = app().await;
    let res = get(&a, "/healthz").await;
    assert_eq!(header(&res, "content-security-policy"), "");
}

#[tokio::test]
async fn vendored_frappe_gantt_is_served() {
    let a = app().await;
    for (path, ty) in [
        (
            "/static/vendor/frappe-gantt/frappe-gantt.umd.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/static/vendor/frappe-gantt/frappe-gantt.css",
            "text/css; charset=utf-8",
        ),
    ] {
        let res = get(&a, path).await;
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        assert_eq!(header(&res, "content-type"), ty, "{path}");
    }
}

#[tokio::test]
async fn vendored_htmx_and_fonts_are_served() {
    let a = app().await;
    for (path, ty) in [
        (
            "/static/vendor/htmx/htmx.min.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/static/vendor/jetbrains-mono/JetBrainsMono-Regular.woff2",
            "font/woff2",
        ),
        (
            "/static/vendor/jetbrains-mono/JetBrainsMono-Bold.woff2",
            "font/woff2",
        ),
    ] {
        let res = get(&a, path).await;
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        assert_eq!(header(&res, "content-type"), ty, "{path}");
    }
}

#[tokio::test]
async fn static_files_revalidate_with_etag() {
    let a = app().await;
    let res = get(&a, "/static/gantt.js").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(header(&res, "cache-control"), "no-cache");
    let etag = header(&res, "etag").to_string();
    assert!(
        etag.starts_with('"') && etag.ends_with('"') && etag.len() == 66,
        "{etag}"
    );

    let cached = |tag: &str| {
        req("GET", "/static/gantt.js")
            .header("if-none-match", tag)
            .body(Body::empty())
            .unwrap()
    };
    let res = send(&a, cached(&etag)).await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&res, "etag"), etag);
    assert!(body(res).await.is_empty());

    let res = send(&a, cached(&format!("W/\"x\", {etag}"))).await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);

    let res = send(&a, cached("\"0000\"")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(!body(res).await.is_empty());

    let other = header(&get(&a, "/static/app.js").await, "etag").to_string();
    assert_ne!(other, etag);
}
