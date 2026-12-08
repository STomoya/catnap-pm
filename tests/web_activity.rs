mod common;

use axum::http::StatusCode;
use catnap::core::tasks::{self, TaskPatch, create_task, update_task};
use catnap::core::types::TaskKey;
use common::web::*;
use common::{db_path, me, new_task, project, raw};

fn k(s: &str) -> TaskKey {
    TaskKey::parse(s).unwrap()
}

fn last_event(a: &Web) -> i64 {
    raw(&db_path(&a.dir))
        .query_row("SELECT max(id) FROM events", [], |r| r.get(0))
        .unwrap()
}

async fn renamed(a: &Web) -> String {
    project(&a.store, "CAT").await;
    let key = create_task(&a.store, &me(), new_task("CAT", "first name"))
        .await
        .unwrap()
        .key;
    let p = TaskPatch {
        title: Some("second name".into()),
        note: Some("tidy up".into()),
        ..TaskPatch::default()
    };
    update_task(&a.store, &me(), &k(&key), p).await.unwrap();
    key
}

#[tokio::test]
async fn activity_shows_old_to_new() {
    let a = app().await;
    let au = login(&a).await;
    let key = renamed(&a).await;
    let res = get_as(&a, "/activity", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains(&key));
    assert!(html.contains("first name") && html.contains("second name"));
    assert!(html.contains("→"));
    assert!(html.contains("tidy up"));
    assert!(html.contains(&format!("/ui/events/{}/undo", last_event(&a))));
    let html = body(get_as(&a, "/activity?actor=agent:nobody", &au).await).await;
    assert!(!html.contains("second name"));
    let html = body(get_as(&a, &format!("/activity?task={key}"), &au).await).await;
    assert!(html.contains("second name"));
    assert!(!html.contains("style="));
}

#[tokio::test]
async fn task_page_shows_its_activity() {
    let a = app().await;
    let au = login(&a).await;
    let key = renamed(&a).await;
    let html = body(get_as(&a, &format!("/t/{key}"), &au).await).await;
    assert!(
        html.contains("first name"),
        "old value appears in the activity section"
    );
}

#[tokio::test]
async fn undo_button_reverts() {
    let a = app().await;
    let au = login(&a).await;
    let key = renamed(&a).await;
    let res = send_form(
        &a,
        "POST",
        &format!("/ui/events/{}/undo", last_event(&a)),
        &[],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        body(res).await.contains(r#"id="feed""#),
        "returns the refreshed feed"
    );
    let t = tasks::get_task(&a.store, &k(&key), 0, None)
        .await
        .unwrap()
        .task;
    assert_eq!(t.title, "first name");
}

#[tokio::test]
async fn undo_conflict_shows_message() {
    let a = app().await;
    let au = login(&a).await;
    let key = renamed(&a).await;
    let rename = last_event(&a);
    let p = TaskPatch {
        title: Some("third name".into()),
        ..TaskPatch::default()
    };
    update_task(&a.store, &me(), &k(&key), p).await.unwrap();
    let res = send_form(&a, "POST", &format!("/ui/events/{rename}/undo"), &[], &au).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(header(&res, "hx-retarget"), "#flash");
    let html = body(res).await;
    assert!(html.contains("changed elsewhere"), "{html}");
    assert!(html.contains("third name"), "{html}");
}

#[tokio::test]
async fn undo_from_task_page_refreshes() {
    let a = app().await;
    let au = login(&a).await;
    let key = renamed(&a).await;
    let req = axum::http::Request::post(format!("/ui/events/{}/undo", last_event(&a)))
        .header("host", "localhost")
        .header("cookie", &au.cookie)
        .header("x-csrf-token", &au.csrf)
        .header("hx-request", "true")
        .header("hx-current-url", format!("http://localhost/t/{key}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let res = send(&a, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(header(&res, "hx-refresh"), "true");
}
