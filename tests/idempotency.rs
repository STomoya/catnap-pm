mod common;

use axum::Router;
use catnap::core::auth::Scope;
use catnap::core::idempotency::{purge_expired, request_hash};
use common::mcp::*;
use common::raw;
use serde_json::{Value, json};

async fn setup() -> (
    tempfile::TempDir,
    catnap::core::store::Store,
    Router,
    String,
) {
    let (d, s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    (d, s, r, t)
}

fn db(d: &tempfile::TempDir) -> rusqlite::Connection {
    raw(&d.path().join("catnap.db"))
}

fn count(d: &tempfile::TempDir, sql: &str) -> i64 {
    db(d).query_row(sql, [], |r| r.get(0)).unwrap()
}

async fn create(r: &Router, t: &str, title: &str, key: &str) -> Value {
    call(
        r,
        t,
        "create_task",
        json!({"project":"CAT","title":title,"idempotency_key":key}),
    )
    .await
    .1
}

#[tokio::test]
async fn same_key_same_args_replays() {
    let (d, _s, r, t) = setup().await;
    let first = tool_ok(&create(&r, &t, "A", "key-00000001").await);
    assert!(first.get("replayed").is_none(), "{first}");
    let second = tool_ok(&create(&r, &t, "A", "key-00000001").await);
    assert_eq!(second["replayed"], true);
    assert_eq!(second["key"], first["key"]);
    assert_eq!(count(&d, "SELECT count(*) FROM tasks"), 1);
    assert_eq!(
        count(&d, "SELECT count(*) FROM events WHERE entity_type='task'"),
        1
    );
}

#[tokio::test]
async fn same_key_different_args_rejected() {
    let (d, _s, r, t) = setup().await;
    tool_ok(&create(&r, &t, "A", "key-00000001").await);
    let e = tool_err(&create(&r, &t, "B", "key-00000001").await);
    assert_eq!(e["error"], "idempotency_key_reused");
    assert_eq!(count(&d, "SELECT count(*) FROM tasks"), 1);
}

#[tokio::test]
async fn same_key_other_tool_rejected() {
    let (d, _s, r, t) = setup().await;
    let (_, v) = call(
        &r,
        &t,
        "create_project",
        json!({"key":"DOG","name":"Dog","idempotency_key":"key-00000002"}),
    )
    .await;
    tool_ok(&v);
    tool_ok(&create(&r, &t, "A", "key-00000003").await);
    let (_, v) = call(
        &r,
        &t,
        "add_comment",
        json!({"task":"CAT-1","body":"hi","idempotency_key":"key-00000002"}),
    )
    .await;
    assert_eq!(tool_err(&v)["error"], "idempotency_key_reused");
    assert_eq!(count(&d, "SELECT count(*) FROM comments"), 0);
}

#[tokio::test]
async fn keys_scoped_per_actor() {
    let (d, s, r, t) = setup().await;
    let other = token(&s, "other", Scope::Write).await;
    tool_ok(&create(&r, &t, "A", "key-00000001").await);
    let v = tool_ok(&create(&r, &other, "A", "key-00000001").await);
    assert!(v.get("replayed").is_none());
    assert_eq!(count(&d, "SELECT count(*) FROM tasks"), 2);
}

#[tokio::test]
async fn expired_key_is_fresh() {
    let (d, _s, r, t) = setup().await;
    tool_ok(&create(&r, &t, "A", "key-00000001").await);
    db(&d)
        .execute(
            "UPDATE idempotency_keys SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ','now','-25 hours')",
            [],
        )
        .unwrap();
    let v = tool_ok(&create(&r, &t, "B", "key-00000001").await);
    assert!(v.get("replayed").is_none(), "{v}");
    assert_eq!(count(&d, "SELECT count(*) FROM tasks"), 2);
}

#[tokio::test]
async fn purge_removes_old_only() {
    let (d, s, r, t) = setup().await;
    tool_ok(&create(&r, &t, "A", "key-00000001").await);
    tool_ok(&create(&r, &t, "B", "key-00000002").await);
    db(&d)
        .execute(
            "UPDATE idempotency_keys SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ','now','-25 hours') WHERE key = 'key-00000001'",
            [],
        )
        .unwrap();
    assert_eq!(purge_expired(&s).await.unwrap(), 1);
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM idempotency_keys WHERE key = 'key-00000002'"
        ),
        1
    );
    assert_eq!(count(&d, "SELECT count(*) FROM idempotency_keys"), 1);
}

#[tokio::test]
async fn key_length_bounds() {
    let (_d, _s, r, t) = setup().await;
    for key in ["k".repeat(7), "k".repeat(129)] {
        let e = tool_err(&create(&r, &t, "A", &key).await);
        assert_eq!(e["error"], "validation", "{key}");
    }
}

#[test]
fn hash_ignores_key_and_order() {
    let a = json!({"project":"CAT","title":"A","labels":["x"],"idempotency_key":"key-1"});
    let b = json!({"labels":["x"],"idempotency_key":"key-2","title":"A","project":"CAT"});
    assert_eq!(
        request_hash("create_task", &a),
        request_hash("create_task", &b)
    );
    assert_ne!(
        request_hash("create_task", &a),
        request_hash("add_comment", &a)
    );
    let c = json!({"project":"CAT","title":"B"});
    assert_ne!(
        request_hash("create_task", &a),
        request_hash("create_task", &c)
    );
}
