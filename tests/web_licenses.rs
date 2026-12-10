mod common;

use axum::http::StatusCode;
use common::web::*;

#[tokio::test]
async fn licenses_requires_session() {
    let a = app().await;
    let res = get(&a, "/licenses").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/login?next=%2Flicenses");
}

#[tokio::test]
async fn licenses_renders_notices() {
    let a = app().await;
    let au = login(&a).await;
    let res = get_as(&a, "/licenses", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Third-party notices"), "{html}");
    assert!(html.contains("htmx 2.0.11"));
    assert!(html.contains("SQLite"));
    assert!(!html.contains("crates:begin"));
}

#[tokio::test]
async fn settings_links_licenses() {
    let a = app().await;
    let au = login(&a).await;
    let html = body(get_as(&a, "/settings", &au).await).await;
    assert!(html.contains("href=\"/licenses\""));
}
