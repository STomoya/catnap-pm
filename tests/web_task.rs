mod common;

use axum::http::StatusCode;
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::tasks::{self, Task, TaskPatch, create_task};
use catnap::core::types::{Status, TaskKey};
use common::web::*;
use common::{me, new_task, project};

async fn task(a: &Web, title: &str, f: impl FnOnce(&mut catnap::core::tasks::NewTask)) -> String {
    let mut n = new_task("CAT", title);
    f(&mut n);
    create_task(&a.store, &me(), n).await.unwrap().key
}

fn key(k: &str) -> TaskKey {
    TaskKey::parse(k).unwrap()
}

async fn current(a: &Web, k: &str) -> Task {
    tasks::get_task(&a.store, &key(k), 0, None)
        .await
        .unwrap()
        .task
}

/// The full edit form as the page renders it, with overrides.
fn edit_fields<'a>(
    t: &'a Task,
    rev: &'a str,
    overrides: &[(&'a str, &'a str)],
) -> Vec<(&'a str, String)> {
    let mut f: Vec<(&str, String)> = vec![
        ("revision", rev.to_string()),
        ("title", t.title.clone()),
        ("body", t.body.clone()),
        ("status", t.status.as_str().to_string()),
        ("priority", t.priority.to_string()),
        (
            "start_date",
            t.start_date.map(|d| d.to_string()).unwrap_or_default(),
        ),
        (
            "due_date",
            t.due_date.map(|d| d.to_string()).unwrap_or_default(),
        ),
        (
            "estimate_minutes",
            t.estimate_minutes
                .map(|m| m.to_string())
                .unwrap_or_default(),
        ),
        ("labels", t.labels.join(", ")),
        ("parent", t.parent.clone().unwrap_or_default()),
        ("note", String::new()),
    ];
    for (k, v) in overrides {
        f.retain(|(n, _)| n != k);
        f.push((k, v.to_string()));
    }
    f
}

async fn save(
    a: &Web,
    au: &Auth,
    k: &str,
    fields: Vec<(&str, String)>,
) -> axum::http::Response<axum::body::Body> {
    let pairs: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (*n, v.as_str())).collect();
    post_form(a, &format!("/ui/tasks/{k}/edit"), &pairs, au).await
}

#[tokio::test]
async fn detail_renders_markdown_body_safely() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| {
        n.body = Some("# Heading\n\n<script>alert(1)</script>\n\n**bold**".into())
    })
    .await;
    let res = get_as(&a, &format!("/t/{k}"), &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("<strong>bold</strong>"));
    assert!(html.contains("&lt;script&gt;"));
    assert!(!html.contains("<script>alert"));
    assert!(!html.contains("style="));
}

#[tokio::test]
async fn detail_404_for_unknown_key() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    assert_eq!(
        get_as(&a, "/t/CAT-99", &au).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_as(&a, "/t/garbage", &au).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn detail_shows_subtasks_dependencies_and_comments() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let pred = task(&a, "the predecessor", |_| {}).await;
    let k = task(&a, "main", |n| {
        n.depends_on = vec![DepSpec {
            task: key(&pred),
            dep_type: DepType::StartToStart,
            lag_days: 2,
        }];
    })
    .await;
    task(&a, "a subtask", |n| n.parent = Some(key(&k))).await;
    tasks::add_comment(&a.store, &me(), &key(&k), "**first** comment".into())
        .await
        .unwrap();
    let html = body(get_as(&a, &format!("/t/{k}"), &au).await).await;
    assert!(html.contains("the predecessor"));
    assert!(html.contains("start_to_start"));
    assert!(html.contains("a subtask"));
    assert!(html.contains("<strong>first</strong> comment"));
}

#[tokio::test]
async fn edit_form_saves_all_fields() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let parent = task(&a, "parent", |_| {}).await;
    let k = task(&a, "t", |_| {}).await;
    let t = current(&a, &k).await;
    let res = save(
        &a,
        &au,
        &k,
        edit_fields(
            &t,
            "1",
            &[
                ("title", "renamed"),
                ("body", "new body"),
                ("status", "doing"),
                ("priority", "0"),
                ("start_date", "2026-12-10"),
                ("due_date", "2026-12-12"),
                ("estimate_minutes", "90"),
                ("labels", "ui, web"),
                ("parent", &parent),
                ("milestone", "1"),
            ],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), format!("/t/{k}"));
    let t = current(&a, &k).await;
    assert_eq!(t.title, "renamed");
    assert_eq!(t.body, "new body");
    assert_eq!(t.status, Status::Doing);
    assert_eq!(t.priority, 0);
    assert_eq!(t.start_date.unwrap().to_string(), "2026-12-10");
    assert_eq!(t.due_date.unwrap().to_string(), "2026-12-12");
    assert_eq!(t.estimate_minutes, Some(90));
    assert_eq!(t.labels, vec!["ui", "web"]);
    assert_eq!(t.parent.as_deref(), Some(parent.as_str()));
    assert!(t.is_milestone);
    assert_eq!(t.revision, 2);
}

#[tokio::test]
async fn unchanged_form_is_noop() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| n.labels = vec!["x".into()]).await;
    let t = current(&a, &k).await;
    save(&a, &au, &k, edit_fields(&t, "1", &[])).await;
    assert_eq!(current(&a, &k).await.revision, 1);
}

#[tokio::test]
async fn edit_stale_revision_conflicts_and_keeps_input() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |_| {}).await;
    let t = current(&a, &k).await;
    let p = TaskPatch {
        title: Some("agent title".into()),
        ..TaskPatch::default()
    };
    tasks::update_task(&a.store, &me(), &key(&k), p)
        .await
        .unwrap();
    let res = save(
        &a,
        &au,
        &k,
        edit_fields(&t, "1", &[("body", "my careful paragraph")]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let html = body(res).await;
    assert!(html.contains("This task changed elsewhere"), "{html}");
    assert!(html.contains("my careful paragraph"), "keeps input");
    assert!(html.contains("agent title"), "shows current");
    assert_eq!(current(&a, &k).await.body, "");
}

#[tokio::test]
async fn edit_validation_keeps_input() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |_| {}).await;
    let t = current(&a, &k).await;
    let res = save(
        &a,
        &au,
        &k,
        edit_fields(
            &t,
            "1",
            &[
                ("due_date", "2026-12-01"),
                ("start_date", "2026-12-05"),
                ("body", "keep me"),
            ],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body(res).await.contains("keep me"));
}

#[tokio::test]
async fn labels_diffed() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| n.labels = vec!["a".into(), "b".into()]).await;
    let t = current(&a, &k).await;
    save(&a, &au, &k, edit_fields(&t, "1", &[("labels", "b, c")])).await;
    assert_eq!(current(&a, &k).await.labels, vec!["b", "c"]);
    let diff: String = common::raw(&common::db_path(&a.dir))
        .query_row(
            "SELECT diff FROM events WHERE action = 'update' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&diff).unwrap();
    assert_eq!(v["labels"]["added"], serde_json::json!(["c"]));
    assert_eq!(v["labels"]["removed"], serde_json::json!(["a"]));
}

#[tokio::test]
async fn add_and_remove_dependency() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let p = task(&a, "pred", |_| {}).await;
    let k = task(&a, "t", |_| {}).await;
    let t = current(&a, &k).await;
    let res = save(
        &a,
        &au,
        &k,
        edit_fields(
            &t,
            "1",
            &[
                ("dep_task", &p),
                ("dep_type", "finish_to_finish"),
                ("dep_lag", "1"),
            ],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let d = tasks::get_task(&a.store, &key(&k), 0, None)
        .await
        .unwrap()
        .dependencies;
    assert_eq!(d.depends_on.len(), 1);
    assert_eq!(d.depends_on[0].dep_type, DepType::FinishToFinish);
    let t = current(&a, &k).await;
    let rm = format!("rm_dep_{p}");
    save(&a, &au, &k, edit_fields(&t, "2", &[(rm.as_str(), "1")])).await;
    let d = tasks::get_task(&a.store, &key(&k), 0, None)
        .await
        .unwrap()
        .dependencies;
    assert!(d.depends_on.is_empty());
}

#[tokio::test]
async fn add_dependency_cycle_shows_cycle_message() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let first = task(&a, "first", |_| {}).await;
    let second = task(&a, "second", |n| {
        n.depends_on = vec![DepSpec {
            task: key(&first),
            dep_type: DepType::FinishToStart,
            lag_days: 0,
        }];
    })
    .await;
    let t = current(&a, &first).await;
    let res = save(
        &a,
        &au,
        &first,
        edit_fields(&t, "1", &[("dep_task", &second)]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body(res).await.contains("cycle"));
}

#[tokio::test]
async fn bad_dependency_type_is_validation() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let p = task(&a, "pred", |_| {}).await;
    let k = task(&a, "t", |_| {}).await;
    let t = current(&a, &k).await;
    let res = save(
        &a,
        &au,
        &k,
        edit_fields(&t, "1", &[("dep_task", &p), ("dep_type", "sideways")]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn shift_dependents_toggle_shifts() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-03".into());
    })
    .await;
    let dep = task(&a, "dependent", |n| {
        n.start_date = Some("2026-12-04".into());
        n.due_date = Some("2026-12-05".into());
        n.depends_on = vec![DepSpec {
            task: key(&k),
            dep_type: DepType::FinishToStart,
            lag_days: 0,
        }];
    })
    .await;
    let t = current(&a, &k).await;
    save(
        &a,
        &au,
        &k,
        edit_fields(
            &t,
            "1",
            &[("due_date", "2026-12-06"), ("shift_dependents", "1")],
        ),
    )
    .await;
    assert_eq!(
        current(&a, &dep).await.start_date.unwrap().to_string(),
        "2026-12-07"
    );
}

#[tokio::test]
async fn comment_added_as_me() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |_| {}).await;
    let res = post_form(
        &a,
        &format!("/ui/tasks/{k}/comments"),
        &[("body", "looks good")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let actor: String = common::raw(&common::db_path(&a.dir))
        .query_row(
            "SELECT actor FROM events WHERE entity_type = 'comment'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(actor, "me");
    assert!(
        body(get_as(&a, &format!("/t/{k}"), &au).await)
            .await
            .contains("looks good")
    );
    let res = post_form(
        &a,
        &format!("/ui/tasks/{k}/comments"),
        &[("body", "  ")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn archive_cascades() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "parent", |_| {}).await;
    let child = task(&a, "child", |n| n.parent = Some(key(&k))).await;
    let res = post_form(
        &a,
        &format!("/ui/tasks/{k}/archive"),
        &[("revision", "1")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(current(&a, &child).await.archived_at.is_some());
    let res = post_form(
        &a,
        &format!("/ui/tasks/{k}/unarchive"),
        &[("revision", "2")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(current(&a, &k).await.archived_at.is_none());
    let res = post_form(
        &a,
        &format!("/ui/tasks/{k}/archive"),
        &[("revision", "1")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn browser_crlf_body_is_noop() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| n.body = Some("a\nb".into())).await;
    let t = current(&a, &k).await;
    save(&a, &au, &k, edit_fields(&t, "1", &[("body", "a\r\nb")])).await;
    let t = current(&a, &k).await;
    assert_eq!((t.body.as_str(), t.revision), ("a\nb", 1));
}

#[tokio::test]
async fn browser_crlf_comment_stored_as_lf() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |_| {}).await;
    post_form(
        &a,
        &format!("/ui/tasks/{k}/comments"),
        &[("body", "x\r\ny")],
        &au,
    )
    .await;
    let stored: String = common::raw(&common::db_path(&a.dir))
        .query_row("SELECT body FROM comments", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, "x\ny");
}

#[tokio::test]
async fn task_editor_keeps_leading_newline() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| n.body = Some("\nfirst".into())).await;
    let html = body(get_as(&a, &format!("/t/{k}"), &au).await).await;
    assert!(html.contains(">\n\nfirst</textarea>"), "{html}");
}

#[tokio::test]
async fn label_case_change_saves() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| n.labels = vec!["UI".into()]).await;
    let t = current(&a, &k).await;
    let res = save(&a, &au, &k, edit_fields(&t, "1", &[("labels", "ui, web")])).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(current(&a, &k).await.labels, vec!["UI", "web"]);
}

#[tokio::test]
async fn non_ascii_label_case_change_saves() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let k = task(&a, "t", |n| n.labels = vec!["Über".into()]).await;
    let t = current(&a, &k).await;
    let res = save(&a, &au, &k, edit_fields(&t, "1", &[("labels", "über")])).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(current(&a, &k).await.labels, vec!["Über"]);
}
