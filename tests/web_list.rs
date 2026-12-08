mod common;

use axum::http::StatusCode;
use catnap::core::tasks::{self, TaskPatch, create_task};
use catnap::core::types::{Status, TaskKey};
use common::web::*;
use common::{me, new_task, project};

async fn task(a: &Web, title: &str, f: impl FnOnce(&mut catnap::core::tasks::NewTask)) -> String {
    let mut n = new_task("CAT", title);
    f(&mut n);
    create_task(&a.store, &me(), n).await.unwrap().key
}

async fn current(a: &Web, key: &str) -> catnap::core::tasks::Task {
    tasks::get_task(&a.store, &TaskKey::parse(key).unwrap(), 0, None)
        .await
        .unwrap()
        .task
}

#[tokio::test]
async fn root_redirects_to_projects_when_empty() {
    let a = app().await;
    let au = login(&a).await;
    let res = get_as(&a, "/", &au).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/projects");
}

#[tokio::test]
async fn root_redirects_to_first_board() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "ZED").await;
    project(&a.store, "CAT").await;
    let res = get_as(&a, "/", &au).await;
    assert_eq!(header(&res, "location"), "/p/CAT/board");
}

#[tokio::test]
async fn create_project_form() {
    let a = app().await;
    let au = login(&a).await;
    let html = body(get_as(&a, "/projects", &au).await).await;
    assert!(html.contains(r#"name="key""#));
    let res = post_form(
        &a,
        "/projects",
        &[("key", "CAT"), ("name", "Catnap v1"), ("description", "")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/p/CAT/board");
    let html = body(get_as(&a, "/projects", &au).await).await;
    assert!(html.contains("Catnap v1"));
    let res = post_form(&a, "/projects", &[("key", "bad key"), ("name", "x")], &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn go_switches_project() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let res = get_as(&a, "/go?project=CAT", &au).await;
    assert_eq!(header(&res, "location"), "/p/CAT/board");
}

#[tokio::test]
async fn list_shows_default_statuses() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    task(&a, "todo task", |_| {}).await;
    task(&a, "backlog task", |n| n.status = Some(Status::Backlog)).await;
    task(&a, "done task", |n| n.status = Some(Status::Done)).await;
    task(&a, "cancelled task", |n| n.status = Some(Status::Cancelled)).await;
    let res = get_as(&a, "/p/CAT/list", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("todo task"));
    assert!(!html.contains("backlog task"));
    assert!(!html.contains("done task"));
    assert!(!html.contains("cancelled task"));
    assert!(!html.contains("style="), "no inline styles under the CSP");
}

#[tokio::test]
async fn list_filters_by_status_and_label() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    task(&a, "alpha", |n| n.labels = vec!["mcp".into()]).await;
    task(&a, "beta", |_| {}).await;
    task(&a, "gamma", |n| {
        n.status = Some(Status::Done);
        n.labels = vec!["mcp".into()];
    })
    .await;
    let html = body(get_as(&a, "/p/CAT/list?label=mcp", &au).await).await;
    assert!(html.contains("alpha") && !html.contains("beta") && !html.contains("gamma"));
    let html = body(get_as(&a, "/p/CAT/list?s_done=1&label=mcp", &au).await).await;
    assert!(html.contains("gamma") && !html.contains("alpha"));
    let html = body(get_as(&a, "/p/CAT/list?q=beta", &au).await).await;
    assert!(html.contains("beta") && !html.contains("alpha"));
}

#[tokio::test]
async fn list_paginates_with_cursor() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    for i in 0..60 {
        task(&a, &format!("task number {i:02}"), |_| {}).await;
    }
    let html = body(get_as(&a, "/p/CAT/list?sort=created_at", &au).await).await;
    assert_eq!(html.matches("task number").count(), 50);
    let start = html.find("cursor=").expect("more link");
    let href_start = html[..start].rfind("href=\"").unwrap() + 6;
    let href_end = href_start + html[href_start..].find('"').unwrap();
    let next = html[href_start..href_end]
        .replace("&amp;", "&")
        .replace("&#38;", "&");
    assert!(next.contains("sort=created_at"), "{next}");
    let html = body(get_as(&a, &next, &au).await).await;
    assert_eq!(html.matches("task number").count(), 10);
}

#[tokio::test]
async fn bad_filter_is_422() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let res = get_as(&a, "/p/CAT/list?due_before=tomorrow", &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let res = get_as(&a, "/p/NOPE/list", &au).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn inline_edit_title_updates_and_bumps_revision() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let key = task(&a, "old title", |_| {}).await;
    let res = send_form(
        &a,
        "PATCH",
        &format!("/ui/tasks/{key}"),
        &[("revision", "1"), ("title", "new title")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("new title"));
    assert!(
        html.contains(r#""revision": "2""#),
        "row carries the new revision: {html}"
    );
    let t = current(&a, &key).await;
    assert_eq!((t.title.as_str(), t.revision), ("new title", 2));
}

#[tokio::test]
async fn inline_edit_status_priority_and_due() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let key = task(&a, "t", |n| n.due_date = Some("2026-12-20".into())).await;
    let path = format!("/ui/tasks/{key}");
    send_form(
        &a,
        "PATCH",
        &path,
        &[("revision", "1"), ("status", "doing")],
        &au,
    )
    .await;
    send_form(
        &a,
        "PATCH",
        &path,
        &[("revision", "2"), ("priority", "0")],
        &au,
    )
    .await;
    let res = send_form(
        &a,
        "PATCH",
        &path,
        &[("revision", "3"), ("due_date", "")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let t = current(&a, &key).await;
    assert_eq!(t.status, Status::Doing);
    assert_eq!(t.priority, 0);
    assert_eq!(t.due_date, None);
}

#[tokio::test]
async fn stale_inline_edit_conflicts() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let key = task(&a, "original", |_| {}).await;
    let p = TaskPatch {
        title: Some("agent edit".into()),
        ..TaskPatch::default()
    };
    tasks::update_task(&a.store, &me(), &TaskKey::parse(&key).unwrap(), p)
        .await
        .unwrap();
    let res = send_form(
        &a,
        "PATCH",
        &format!("/ui/tasks/{key}"),
        &[("revision", "1"), ("title", "stale edit")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(header(&res, "hx-retarget"), "#flash");
    let html = body(res).await;
    assert!(html.contains("This task changed elsewhere"), "{html}");
    assert!(html.contains("agent edit"), "{html}");
    assert_eq!(current(&a, &key).await.title, "agent edit");
}

#[tokio::test]
async fn inline_edit_validation_422() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let key = task(&a, "t", |_| {}).await;
    let res = send_form(
        &a,
        "PATCH",
        &format!("/ui/tasks/{key}"),
        &[("revision", "1"), ("title", "  ")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(current(&a, &key).await.title, "t");
}

#[tokio::test]
async fn subtask_progress_shown() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let parent = task(&a, "parent", |_| {}).await;
    for (i, st) in [Status::Done, Status::Done, Status::Todo]
        .into_iter()
        .enumerate()
    {
        task(&a, &format!("child {i}"), |n| {
            n.parent = Some(TaskKey::parse(&parent).unwrap());
            n.status = Some(st);
        })
        .await;
    }
    let html = body(get_as(&a, "/p/CAT/list", &au).await).await;
    assert!(html.contains("2/3"), "{html}");
}

#[tokio::test]
async fn new_task_creates_and_redirects() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let res = post_form(
        &a,
        "/ui/tasks",
        &[
            ("project", "CAT"),
            ("title", "from the ui"),
            ("status", "todo"),
            ("priority", "1"),
            ("due_date", "2026-12-24"),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/t/CAT-1");
    let t = current(&a, "CAT-1").await;
    assert_eq!(t.title, "from the ui");
    assert_eq!(t.priority, 1);
    let res = post_form(&a, "/ui/tasks", &[("project", "CAT"), ("title", "")], &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn search_finds_task_and_document() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    task(&a, "flamingo migration", |_| {}).await;
    catnap::core::documents::write_document(
        &a.store,
        &me(),
        &a.cfg.documents,
        catnap::core::documents::WriteDoc {
            project: catnap::core::types::ProjectKey::parse("CAT").unwrap(),
            path: "notes/birds.md".into(),
            content: "a flamingo stands on one leg".into(),
            expected_revision: None,
            note: None,
        },
    )
    .await
    .unwrap();
    let html = body(get_as(&a, "/search?q=flamingo", &au).await).await;
    assert!(html.contains("/t/CAT-1"), "{html}");
    assert!(html.contains("notes/birds.md"), "{html}");
    let res = get_as(&a, "/search", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn save_filter_from_list_and_apply() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    task(&a, "alpha", |n| n.labels = vec!["mcp".into()]).await;
    task(&a, "beta", |_| {}).await;
    let res = post_form(
        &a,
        "/ui/filters",
        &[
            ("name", "mcp only"),
            ("project", "CAT"),
            ("label", "mcp"),
            ("s_todo", "1"),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let loc = header(&res, "location").to_string();
    assert!(loc.starts_with("/p/CAT/list?saved="), "{loc}");
    let html = body(get_as(&a, &loc, &au).await).await;
    assert!(html.contains("alpha") && !html.contains("beta"));
    assert!(
        html.contains(r#"value="mcp only""#),
        "the saved filter is offered: {html}"
    );
    let res = post_form(
        &a,
        "/ui/filters/mcp%20only/delete",
        &[("project", "CAT")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(
        catnap::core::filters::list_filters(&a.store, 1)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn filter_with_slash_can_be_deleted() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let f = catnap::core::task_list::TaskFilter::default();
    catnap::core::filters::save_filter(&a.store, &me(), "p0/p1", &f)
        .await
        .unwrap();
    let html = body(get_as(&a, "/p/CAT/list?saved=p0%2Fp1", &au).await).await;
    assert!(html.contains("/ui/filters/p0%2Fp1/delete"), "{html}");
    let res = post_form(&a, "/ui/filters/p0%2Fp1/delete", &[("project", "CAT")], &au).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(
        catnap::core::filters::list_filters(&a.store, 1)
            .await
            .unwrap()
            .is_empty()
    );
}
