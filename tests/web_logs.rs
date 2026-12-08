// Log-capture tests live in their own binary: tracing caches callsite interest globally, so tests
// running without a subscriber in the same process could disable the very lines these tests look for.
mod common;

use axum::body::Body;
use catnap::core::auth;
use common::web::*;

#[tokio::test]
async fn request_log_has_no_body() {
    let (logs, _g) = capture_logs();
    let a = app().await;
    auth::set_password(&a.store, 1, auth::hash_password(PASSWORD).unwrap())
        .await
        .unwrap();
    send(
        &a,
        req("POST", "/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("password=hunter2-secret"))
            .unwrap(),
    )
    .await;
    let text = logs.text();
    assert!(
        text.contains("POST /login"),
        "request log line expected: {text}"
    );
    assert!(!text.contains("hunter2-secret"));
}
