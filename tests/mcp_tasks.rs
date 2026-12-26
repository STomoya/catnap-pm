mod common;

use axum::Router;
use common::mcp::*;
use serde_json::{Value, json};

async fn setup() -> (tempfile::TempDir, Router, String) {
    let (d, _s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    (d, r, t)
}

async fn ok(r: &Router, t: &str, tool: &str, args: Value) -> Value {
    let (_, v) = call(r, t, tool, args).await;
    tool_ok(&v)
}

async fn err(r: &Router, t: &str, tool: &str, args: Value) -> Value {
    let (_, v) = call(r, t, tool, args).await;
    tool_err(&v)
}

#[tokio::test]
async fn create_then_get() {
    let (_d, r, t) = setup().await;
    let task = ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"First","priority":1}),
    )
    .await;
    assert_eq!(task["key"], "CAT-1");
    assert_eq!(task["revision"], 1);
    ok(
        &r,
        &t,
        "add_comment",
        json!({"task":"CAT-1","body":"older"}),
    )
    .await;
    ok(
        &r,
        &t,
        "add_comment",
        json!({"task":"CAT-1","body":"newer"}),
    )
    .await;
    let got = ok(&r, &t, "get_task", json!({"task":"CAT-1"})).await;
    assert_eq!(got["task"]["revision"], 1);
    assert_eq!(got["task"]["priority"], 1);
    assert_eq!(got["comments"][0]["body"], "newer");
    assert_eq!(got["comments"][1]["body"], "older");
}

#[tokio::test]
async fn stale_revision_conflict_reaches_agent() {
    let (_d, r, t) = setup().await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    let w = ok(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","title":"B","expected_revision":1}),
    )
    .await;
    assert_eq!(w["task"]["revision"], 2);
    let e = err(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","title":"C","expected_revision":1}),
    )
    .await;
    assert_eq!(e["error"], "conflict");
    assert_eq!(e["current_revision"], 2);
    assert_eq!(e["current"]["key"], "CAT-1");
    assert_eq!(e["current"]["title"], "B");
}

#[tokio::test]
async fn null_clears_due_date() {
    let (_d, r, t) = setup().await;
    ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"A","due_date":"2026-12-31"}),
    )
    .await;
    let w = ok(&r, &t, "update_task", json!({"task":"CAT-1","title":"B"})).await;
    assert_eq!(w["task"]["due_date"], "2026-12-31");
    let w = ok(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","due_date":null}),
    )
    .await;
    assert_eq!(w["task"]["due_date"], Value::Null);
}

#[tokio::test]
async fn add_actual_minutes_needs_revision() {
    let (_d, r, t) = setup().await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    let e = err(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","add_actual_minutes":30}),
    )
    .await;
    assert_eq!(e["error"], "validation");
}

#[tokio::test]
async fn depends_on_over_mcp() {
    let (_d, r, t) = setup().await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"B","depends_on":[{"task":"CAT-1","type":"start_to_start","lag_days":1}]}),
    )
    .await;
    let a = ok(&r, &t, "get_task", json!({"task":"CAT-1"})).await;
    assert_eq!(
        a["dependencies"]["dependents"],
        json!([{"task":"CAT-2","title":"B","status":"todo","type":"start_to_start","lag_days":1}])
    );
    ok(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-2","depends_on_remove":["CAT-1"]}),
    )
    .await;
    let b = ok(&r, &t, "get_task", json!({"task":"CAT-2"})).await;
    assert_eq!(b["dependencies"]["depends_on"], json!([]));
    let e = err(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-2","depends_on_add":[{"task":"CAT-1","weight":3}]}),
    )
    .await;
    assert_eq!(e["error"], "validation");
}

#[tokio::test]
async fn cycle_error_over_mcp() {
    let (_d, r, t) = setup().await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"B","depends_on":[{"task":"CAT-1"}]}),
    )
    .await;
    let e = err(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","depends_on_add":[{"task":"CAT-2"}]}),
    )
    .await;
    assert_eq!(e["error"], "cycle");
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("CAT-1 -> CAT-2 -> CAT-1"),
        "{e}"
    );
}

#[tokio::test]
async fn shift_over_mcp() {
    let (_d, r, t) = setup().await;
    ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"A","start_date":"2026-12-01","due_date":"2026-12-02"}),
    )
    .await;
    ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"B","start_date":"2026-12-03","due_date":"2026-12-03","depends_on":[{"task":"CAT-1"}]}),
    )
    .await;
    let w = ok(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","due_date":"2026-12-05","shift_dependents":true}),
    )
    .await;
    assert_eq!(w["changed"][0]["key"], "CAT-2");
}

#[tokio::test]
async fn get_schedule_over_mcp() {
    let (_d, s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    let reader = token(&s, "reader", catnap::core::auth::Scope::Read).await;
    let v = ok(
        &r,
        &reader,
        "get_schedule",
        json!({"project":"CAT","horizon_days":7}),
    )
    .await;
    for k in [
        "today",
        "timezone",
        "overdue",
        "due_soon",
        "blocked",
        "ready",
        "constraint_violations",
        "critical_path",
        "counts",
    ] {
        assert!(v.get(k).is_some(), "missing {k}: {v}");
    }
    assert_eq!(v["ready"][0]["key"], "CAT-1");
    let e = err(&r, &t, "get_schedule", json!({"horizon_days":0})).await;
    assert_eq!(e["error"], "validation");
}

#[tokio::test]
async fn not_found_is_actionable() {
    let (_d, r, t) = setup().await;
    let e = err(&r, &t, "get_task", json!({"task":"CAT-99"})).await;
    assert_eq!(e["error"], "not_found");
    assert!(
        e["message"].as_str().unwrap().contains("call list_tasks"),
        "{e}"
    );
}

#[tokio::test]
async fn wrong_types_are_validation() {
    let (_d, r, t) = setup().await;
    let e = err(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"A","priority":"high"}),
    )
    .await;
    assert_eq!(e["error"], "validation");
    assert!(e["message"].as_str().unwrap().contains("priority"), "{e}");
    let e = err(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"A","foo":1}),
    )
    .await;
    assert_eq!(e["error"], "validation");
    assert!(e["message"].as_str().unwrap().contains("foo"), "{e}");
}

#[tokio::test]
async fn note_over_500_rejected() {
    let (_d, r, t) = setup().await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    let e = err(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-1","title":"B","note":"n".repeat(501)}),
    )
    .await;
    assert_eq!(e["error"], "validation");
}

#[tokio::test]
async fn list_tasks_via_mcp() {
    let (_d, r, t) = setup().await;
    for i in 0..3 {
        ok(
            &r,
            &t,
            "create_task",
            json!({"project":"CAT","title":format!("T{i}")}),
        )
        .await;
    }
    let page = ok(
        &r,
        &t,
        "list_tasks",
        json!({"filter":{"project":"CAT"},"limit":2}),
    )
    .await;
    assert_eq!(page["tasks"].as_array().unwrap().len(), 2);
    let cursor = page["next_cursor"].as_str().unwrap().to_string();
    let page = ok(
        &r,
        &t,
        "list_tasks",
        json!({"filter":{"project":"CAT"},"limit":2,"cursor":cursor}),
    )
    .await;
    assert_eq!(page["tasks"].as_array().unwrap().len(), 1);
    assert!(page["next_cursor"].is_null());
    let e = err(&r, &t, "list_tasks", json!({"filter":{"bogus":1}})).await;
    assert_eq!(e["error"], "validation");
}

#[tokio::test]
async fn writes_return_saved_dependencies() {
    let (_d, r, t) = setup().await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"A"})).await;
    ok(&r, &t, "create_task", json!({"project":"CAT","title":"C"})).await;
    let b = ok(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"B","depends_on":[{"task":"CAT-1","lag_days":2}]}),
    )
    .await;
    assert_eq!(
        b["depends_on"],
        json!([{"task":"CAT-1","title":"A","status":"todo","type":"finish_to_start","lag_days":2}])
    );
    let u = ok(
        &r,
        &t,
        "update_task",
        json!({"task":"CAT-3","depends_on_add":[{"task":"CAT-2"}],"depends_on_remove":["CAT-1"]}),
    )
    .await;
    assert_eq!(
        u["task"]["depends_on"],
        json!([{"task":"CAT-2","title":"C","status":"todo","type":"finish_to_start","lag_days":0}])
    );
    let plain = ok(&r, &t, "create_task", json!({"project":"CAT","title":"D"})).await;
    assert_eq!(plain["depends_on"], json!([]));
}
