mod common;

use axum::http::StatusCode;
use catnap::core::auth;
use common::mcp::*;
use common::raw;
use serde_json::{Value, json};

#[tokio::test]
async fn discover_advertises_both_versions() {
    let (_d, _s, r, t) = app().await;
    let body =
        json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta": meta()}});
    let req = post(
        Some(&t),
        &[
            ("mcp-protocol-version", NEW),
            ("mcp-method", "server/discover"),
        ],
        body,
    );
    let (s, _, v) = send(&r, req).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let text = v["result"].to_string();
    assert!(text.contains(NEW) && text.contains(OLD), "{v}");
}

#[tokio::test]
async fn tools_list_has_the_twelve() {
    let (_d, _s, r, t) = app().await;
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta": meta()}});
    let req = post(
        Some(&t),
        &[("mcp-protocol-version", NEW), ("mcp-method", "tools/list")],
        body,
    );
    let (_, _, v) = send(&r, req).await;
    let tools = v["result"]["tools"].as_array().expect("tools").clone();
    let mut names: Vec<String> = tools
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    let spec: Value = serde_json::from_str(include_str!("../mcp-tools.json")).unwrap();
    let in_spec: Vec<&str> = spec["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let mut want: Vec<String> = catnap::mcp::catalog::IMPLEMENTED
        .iter()
        .map(|n| n.to_string())
        .collect();
    want.sort();
    assert_eq!(names, want);
    assert!(want.iter().all(|n| in_spec.contains(&n.as_str())));
    // M2 serves every spec tool except those whose milestones haven't landed yet.
    let mut deferred: Vec<String> = in_spec
        .iter()
        .filter(|n| !["get_schedule", "link_github"].contains(n))
        .map(|n| n.to_string())
        .collect();
    deferred.sort();
    assert_eq!(want, deferred);
    for t in &tools {
        assert_eq!(t["annotations"]["destructiveHint"], json!(false), "{t}");
    }
}

#[tokio::test]
async fn new_version_call_works() {
    let (d, _s, r, t) = app().await;
    let (s, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(tool_ok(&v)["key"], "CAT");
    let actor: String = raw(&d.path().join("catnap.db"))
        .query_row(
            "SELECT actor FROM events WHERE entity_type='project'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(actor, "agent:test");
}

#[tokio::test]
async fn legacy_initialize_then_call_without_session() {
    let (_d, _s, r, t) = app().await;
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion": OLD, "capabilities": {}, "clientInfo": {"name":"c","version":"1"}}});
    let (s, _, v) = send(&r, post(Some(&t), &[], init)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["result"]["protocolVersion"], OLD, "{v}");
    let (s, v) = call_legacy(&r, &t, "list_projects", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(tool_ok(&v)["projects"].is_array(), "{v}");
}

#[tokio::test]
async fn missing_mcp_headers_rejected() {
    let (_d, _s, r, t) = app().await;
    let req = post(
        Some(&t),
        &[("mcp-protocol-version", NEW)],
        tool_body("list_projects", json!({}), true),
    );
    let (s, _, v) = send(&r, req).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn mismatched_mcp_name_rejected() {
    let (d, _s, r, t) = app().await;
    let req = post(
        Some(&t),
        &[
            ("mcp-protocol-version", NEW),
            ("mcp-method", "tools/call"),
            ("mcp-name", "list_projects"),
        ],
        tool_body("create_project", json!({"key":"CAT","name":"Cat"}), true),
    );
    let (s, _, v) = send(&r, req).await;
    assert!(s.is_client_error() || v.get("error").is_some(), "{s} {v}");
    let n: i64 = raw(&d.path().join("catnap.db"))
        .query_row("SELECT count(*) FROM projects", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

async fn expect_401(token: Option<&str>) {
    let (_d, _s, r, _t) = app().await;
    let req = post(
        token,
        &[
            ("mcp-protocol-version", NEW),
            ("mcp-method", "tools/call"),
            ("mcp-name", "list_projects"),
        ],
        tool_body("list_projects", json!({}), true),
    );
    let (s, h, _) = send(&r, req).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(h.get("www-authenticate").unwrap(), "Bearer");
}

#[tokio::test]
async fn no_token_401() {
    expect_401(None).await;
}

#[tokio::test]
async fn bad_token_401() {
    expect_401(Some("catnap_notarealtokenatallnotarealtokenatallxxxxx")).await;
}

#[tokio::test]
async fn revoked_token_rejected_next_call() {
    let (_d, s, r, t) = app().await;
    let (st, _) = call(&r, &t, "list_projects", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    auth::revoke_token(&s, 1, "test").await.unwrap();
    let (st, _) = call(&r, &t, "list_projects", json!({})).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unknown_tool_is_tool_error() {
    let (_d, _s, r, t) = app().await;
    let (_, v) = call(&r, &t, "get_schedule", json!({})).await;
    let e = tool_err(&v);
    assert_eq!(e["error"], "validation");
    assert!(
        e["message"].as_str().unwrap().contains("get_schedule"),
        "{e}"
    );
}

#[tokio::test]
async fn tool_error_shape() {
    let (_d, _s, r, t) = app().await;
    let args = json!({"key":"CAT","name":"Cat"});
    call(&r, &t, "create_project", args.clone()).await;
    let (_, v) = call(&r, &t, "create_project", args).await;
    let e = tool_err(&v);
    assert_eq!(e["error"], "validation", "{v}");
    let text = v["result"]["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed, e);
}
