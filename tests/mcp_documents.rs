mod common;

use axum::Router;
use axum::http::StatusCode;
use catnap::core::auth::Scope;
use catnap::core::store::Store;
use common::mcp::*;
use serde_json::{Value, json};

async fn setup() -> (tempfile::TempDir, Store, Router, String) {
    let (d, s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    (d, s, r, t)
}

async fn ok(r: &Router, t: &str, tool: &str, args: Value) -> Value {
    let (_, v) = call(r, t, tool, args).await;
    tool_ok(&v)
}

#[tokio::test]
async fn write_read_list_delete_roundtrip() {
    let (_d, _s, r, t) = setup().await;
    let w = ok(
        &r,
        &t,
        "write_document",
        json!({"project":"CAT","path":"spec/a.md","content":"hello"}),
    )
    .await;
    assert_eq!(w["revision"], 1);
    assert_eq!(w["size"], 5);
    let rd = ok(
        &r,
        &t,
        "read_document",
        json!({"project":"CAT","path":"spec/a.md"}),
    )
    .await;
    assert_eq!(rd["content"], "hello");
    assert_eq!(rd["path"], "spec/a.md");
    let ls = ok(
        &r,
        &t,
        "list_documents",
        json!({"project":"CAT","prefix":"spec/"}),
    )
    .await;
    assert_eq!(ls["documents"].as_array().unwrap().len(), 1);
    assert!(ls["documents"][0].get("content").is_none());
    let del = ok(
        &r,
        &t,
        "delete_document",
        json!({"project":"CAT","path":"spec/a.md","expected_revision":1}),
    )
    .await;
    assert!(del["archived_at"].is_string());
    let ls = ok(&r, &t, "list_documents", json!({"project":"CAT"})).await;
    assert!(ls["documents"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn read_token_reads_but_cannot_write() {
    let (_d, s, r, t) = setup().await;
    ok(
        &r,
        &t,
        "write_document",
        json!({"project":"CAT","path":"a.md","content":"x"}),
    )
    .await;
    let reader = token(&s, "reader", Scope::Read).await;
    ok(
        &r,
        &reader,
        "read_document",
        json!({"project":"CAT","path":"a.md"}),
    )
    .await;
    ok(&r, &reader, "list_documents", json!({"project":"CAT"})).await;
    for (tool, args) in [
        (
            "write_document",
            json!({"project":"CAT","path":"b.md","content":"x"}),
        ),
        ("delete_document", json!({"project":"CAT","path":"a.md"})),
    ] {
        let (status, _) = call(&r, &reader, tool, args).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{tool}");
    }
}

#[tokio::test]
async fn write_conflict_shape() {
    let (_d, _s, r, t) = setup().await;
    ok(
        &r,
        &t,
        "write_document",
        json!({"project":"CAT","path":"a.md","content":"x"}),
    )
    .await;
    let (_, v) = call(
        &r,
        &t,
        "write_document",
        json!({"project":"CAT","path":"a.md","content":"y"}),
    )
    .await;
    let e = tool_err(&v);
    assert_eq!(e["error"], "conflict");
    assert_eq!(e["current_revision"], 1);
    assert_eq!(e["current"]["path"], "a.md");
    assert!(e["current"].get("content").is_none(), "{e}");
}

#[tokio::test]
async fn half_mib_document_fits_body_limit() {
    let (_d, _s, r, t) = setup().await;
    let content = "\"".repeat(524_288);
    let w = ok(
        &r,
        &t,
        "write_document",
        json!({"project":"CAT","path":"big.md","content":content}),
    )
    .await;
    assert_eq!(w["size"], 524_288);
}
