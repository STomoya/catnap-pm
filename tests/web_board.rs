mod common;

use axum::http::StatusCode;
use catnap::core::tasks::{self, TaskPatch, create_task};
use catnap::core::types::{Status, TaskKey};
use common::web::*;
use common::{me, new_task, project};

async fn task(a: &Web, title: &str, st: Status) -> String {
    let mut n = new_task("CAT", title);
    n.status = Some(st);
    create_task(&a.store, &me(), n).await.unwrap().key
}

fn k(s: &str) -> TaskKey {
    TaskKey::parse(s).unwrap()
}

#[tokio::test]
async fn board_columns_and_backlog_panel() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    task(&a, "todo card", Status::Todo).await;
    task(&a, "doing card", Status::Doing).await;
    task(&a, "blocked card", Status::Blocked).await;
    task(&a, "done card", Status::Done).await;
    task(&a, "backlog card", Status::Backlog).await;
    task(&a, "cancelled card", Status::Cancelled).await;
    let res = get_as(&a, "/p/CAT/board", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    for c in [
        "todo card",
        "doing card",
        "blocked card",
        "done card",
        "backlog card",
    ] {
        assert!(html.contains(c), "{c}");
    }
    assert!(!html.contains("cancelled card"));
    for col in [
        r#"data-status="todo""#,
        r#"data-status="doing""#,
        r#"data-status="blocked""#,
        r#"data-status="done""#,
        r#"data-status="backlog""#,
    ] {
        assert!(html.contains(col), "{col}");
    }
    assert!(!html.contains("style="));
}

#[tokio::test]
async fn board_orders_by_sort_order() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let first = task(&a, "first card", Status::Todo).await;
    let second = task(&a, "second card", Status::Todo).await;
    tasks::reorder_task(
        &a.store,
        &me(),
        &k(&second),
        tasks::Reorder {
            status: None,
            after: None,
            before: Some(k(&first)),
            expected_revision: Some(1),
        },
    )
    .await
    .unwrap();
    let html = body(get_as(&a, "/p/CAT/board", &au).await).await;
    assert!(html.find("second card").unwrap() < html.find("first card").unwrap());
}

#[tokio::test]
async fn stale_drag_conflicts() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let key = task(&a, "card", Status::Todo).await;
    let p = TaskPatch {
        title: Some("agent moved it".into()),
        ..TaskPatch::default()
    };
    tasks::update_task(&a.store, &me(), &k(&key), p)
        .await
        .unwrap();
    let res = send_form(
        &a,
        "POST",
        &format!("/ui/tasks/{key}/move"),
        &[("revision", "1"), ("status", "doing")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(header(&res, "hx-retarget"), "#flash");
    assert!(body(res).await.contains("This task changed elsewhere"));
    let t = tasks::get_task(&a.store, &k(&key), 0, None)
        .await
        .unwrap()
        .task;
    assert_eq!(t.status, Status::Todo);
}

#[tokio::test]
async fn drag_to_done_moves_card() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let done = task(&a, "already done", Status::Done).await;
    let key = task(&a, "card", Status::Todo).await;
    let res = send_form(
        &a,
        "POST",
        &format!("/ui/tasks/{key}/move"),
        &[
            ("revision", "1"),
            ("status", "done"),
            ("after", ""),
            ("before", &done),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains(r#"id="board""#), "returns the board");
    let t = tasks::get_task(&a.store, &k(&key), 0, None)
        .await
        .unwrap()
        .task;
    assert_eq!(t.status, Status::Done);
    let d = tasks::get_task(&a.store, &k(&done), 0, None)
        .await
        .unwrap()
        .task;
    assert!(t.sort_order < d.sort_order);
}
