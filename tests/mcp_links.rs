mod common;

use catnap::core::auth::Scope;
use catnap::core::tasks::create_task;
use common::gh_mock::GhMock;
use common::mcp::{app_with_github, call, token, tool_err, tool_ok};
use common::{me, new_task, project};
use serde_json::json;

async fn setup() -> (
    GhMock,
    tempfile::TempDir,
    catnap::core::store::Store,
    axum::Router,
    String,
) {
    let m = GhMock::start().await;
    let (d, s, r, t) = app_with_github(&m.url()).await;
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "one"))
        .await
        .unwrap();
    m.json(
        "/repos/o/r/pulls/7",
        json!({"number":7,"title":"Fix login","state":"closed","merged_at":"2026-12-01T00:00:00Z","html_url":"https://github.com/o/r/pull/7"}),
    );
    (m, d, s, r, t)
}

#[tokio::test]
async fn link_pr_via_mcp_returns_synced_link() {
    let (_m, _d, _s, r, t) = setup().await;
    let (_, v) = call(
        &r,
        &t,
        "link_github",
        json!({"task":"CAT-1","kind":"pr","ref":"7","repo":"o/r"}),
    )
    .await;
    let out = tool_ok(&v);
    assert_eq!(out["synced"], true);
    assert_eq!(out["link"]["title"], "Fix login");
    assert_eq!(out["link"]["source"], "manual");
    assert!(out.get("reason").is_none(), "{out}");
}

#[tokio::test]
async fn get_task_shows_links() {
    let (_m, _d, _s, r, t) = setup().await;
    call(
        &r,
        &t,
        "link_github",
        json!({"task":"CAT-1","kind":"pr","ref":"7","repo":"o/r"}),
    )
    .await;
    let (_, v) = call(&r, &t, "get_task", json!({"task":"CAT-1"})).await;
    let out = tool_ok(&v);
    assert_eq!(out["links"][0]["state"], "merged");
    assert_eq!(out["links"][0]["kind"], "pr");
}

#[tokio::test]
async fn read_token_cannot_link() {
    let (_m, _d, s, r, _t) = setup().await;
    let read = token(&s, "reader", Scope::Read).await;
    let (st, v) = call(
        &r,
        &read,
        "link_github",
        json!({"task":"CAT-1","kind":"pr","ref":"7","repo":"o/r"}),
    )
    .await;
    assert_eq!(st, axum::http::StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["error"], "forbidden");
}

#[tokio::test]
async fn no_repo_anywhere_is_validation() {
    let (_m, _d, _s, r, t) = setup().await;
    let (_, v) = call(
        &r,
        &t,
        "link_github",
        json!({"task":"CAT-1","kind":"pr","ref":"7"}),
    )
    .await;
    let e = tool_err(&v);
    assert_eq!(e["error"], "validation");
    assert!(
        e["message"].as_str().unwrap().contains("default_repo"),
        "{e}"
    );
}
