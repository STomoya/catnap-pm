mod common;

use axum::http::StatusCode;
use catnap::core::auth::Scope;
use common::mcp::*;
use common::raw;
use serde_json::json;

fn project_args(key: &str) -> serde_json::Value {
    json!({"key": key, "name": key})
}

fn count_projects(d: &tempfile::TempDir) -> i64 {
    raw(&d.path().join("catnap.db"))
        .query_row("SELECT count(*) FROM projects", [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn read_token_cannot_write_new_version() {
    let (d, s, r, _t) = app().await;
    let reader = token(&s, "reader", Scope::Read).await;
    let (st, v) = call(&r, &reader, "create_project", project_args("CAT")).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["error"], "forbidden");
    assert_eq!(count_projects(&d), 0);
}

#[tokio::test]
async fn read_token_cannot_write_legacy() {
    let (d, s, r, _t) = app().await;
    let reader = token(&s, "reader", Scope::Read).await;
    let (st, v) = call_legacy(&r, &reader, "create_project", project_args("CAT")).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(count_projects(&d), 0);
}

#[tokio::test]
async fn read_token_can_read() {
    let (_d, s, r, _t) = app().await;
    let reader = token(&s, "reader", Scope::Read).await;
    let (st, v) = call(&r, &reader, "list_projects", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(tool_ok(&v)["projects"].is_array());
}

#[tokio::test]
async fn rate_limit_429_with_retry_after() {
    let (_d, _s, r, t) = app_with(|c| c.limits.writes_per_minute = 3).await;
    let (st, _) = call(&r, &t, "create_project", project_args("AA")).await;
    assert_eq!(st, StatusCode::OK);
    let req = post(
        Some(&t),
        &[
            ("mcp-protocol-version", NEW),
            ("mcp-method", "tools/call"),
            ("mcp-name", "create_project"),
        ],
        tool_body("create_project", project_args("BB"), true),
    );
    let (st, h, v) = send(&r, req).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{v}");
    let retry: u64 = h["retry-after"].to_str().unwrap().parse().unwrap();
    assert!(retry >= 1);
    assert_eq!(v["error"], "rate_limited");
    assert!(v["retry_after_seconds"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn limits_zero_disable() {
    let (d, _s, r, t) = app_with(|c| {
        c.limits.writes_per_minute = 0;
        c.limits.calls_per_minute = 0;
    })
    .await;
    for i in 0..100 {
        let (st, v) = call(&r, &t, "create_project", project_args(&format!("P{i:03}"))).await;
        assert_eq!(st, StatusCode::OK, "{i}: {v}");
    }
    assert_eq!(count_projects(&d), 100);
}

#[tokio::test]
async fn buckets_are_per_actor() {
    let (_d, s, r, a) = app_with(|c| c.limits.writes_per_minute = 3).await;
    let b = token(&s, "other", Scope::Write).await;
    call(&r, &a, "create_project", project_args("AA")).await;
    let (st, _) = call(&r, &a, "create_project", project_args("BB")).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    let (st, _) = call(&r, &b, "create_project", project_args("CC")).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn repeated_errors_message() {
    let (_d, _s, r, t) = app().await;
    for _ in 0..5 {
        let (_, v) = call(&r, &t, "get_task", json!({"task":"CAT-404"})).await;
        assert_eq!(tool_err(&v)["error"], "not_found");
    }
    let (_, v) = call(&r, &t, "get_task", json!({"task":"CAT-404"})).await;
    let e = tool_err(&v);
    assert_eq!(e["error"], "repeated_errors");
    assert_eq!(
        e["message"],
        "The same error has occurred repeatedly. Stop retrying this call and report the problem to the user."
    );
}

#[tokio::test]
async fn loop_detected_via_mcp() {
    let (d, _s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", project_args("CAT")).await;
    tool_ok(&v);
    let (_, v) = call(&r, &t, "create_task", json!({"project":"CAT","title":"x"})).await;
    tool_ok(&v);
    let args = json!({"task":"CAT-1","body":"same again"});
    for _ in 0..5 {
        let (_, v) = call(&r, &t, "add_comment", args.clone()).await;
        tool_ok(&v);
    }
    let (_, v) = call(&r, &t, "add_comment", args).await;
    assert_eq!(tool_err(&v)["error"], "loop_detected");
    let comments: i64 = raw(&d.path().join("catnap.db"))
        .query_row("SELECT count(*) FROM comments", [], |r| r.get(0))
        .unwrap();
    assert_eq!(comments, 5);
}
