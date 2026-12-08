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

#[tokio::test]
async fn no_log_line_contains_note_body() {
    use serde_json::json;
    let (logs, _g) = capture_logs();
    let a = app().await;
    let au = login(&a).await;
    let title = "Zebra-title-7781";
    let text = "quagga-body-5521";
    let res = send_json(
        &a,
        "POST",
        "/ui/notes",
        &json!({"title": title, "body": text}),
        &au,
    )
    .await;
    let id: i64 = serde_json::from_str::<serde_json::Value>(&body(res).await).unwrap()["id"]
        .as_i64()
        .unwrap();
    let put = json!({"title": title, "body": format!("{text} again"), "expected_revision": 1});
    send_json(&a, "PUT", &format!("/ui/notes/{id}"), &put, &au).await;
    send_json(&a, "PUT", &format!("/ui/notes/{id}"), &put, &au).await;
    let token = ["gh", "p_", "aB3dE5gH7jK9mN1pQ2sT4vW6yZ8aB3dE5gH7j"].concat();
    send_json(
        &a,
        "PUT",
        "/ui/clipboard",
        &json!({"body": format!("{text} {token}")}),
        &au,
    )
    .await;
    let out = logs.text();
    assert!(
        out.contains("/ui/notes"),
        "request lines are captured: {out}"
    );
    for secret in [title, text, &token] {
        assert!(!out.contains(secret), "{secret} leaked into logs: {out}");
    }
}
