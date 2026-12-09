mod common;

use axum::http::StatusCode;
use catnap::core::calendar::{add_days, today};
use catnap::core::tasks::{NewTask, create_task};
use catnap::core::types::Status;
use common::web::*;
use common::{db_path, me, new_task, project, raw};

const ZONE: &str = "Pacific/Kiritimati";

async fn mk(a: &Web, proj: &str, title: &str, f: impl FnOnce(&mut NewTask)) {
    let mut n = new_task(proj, title);
    f(&mut n);
    create_task(&a.store, &me(), n).await.unwrap();
}

fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html
        .find(&format!(r#"id="{id}""#))
        .unwrap_or_else(|| panic!("no section {id}"));
    let rest = &html[start..];
    &rest[..rest.find("</section>").unwrap()]
}

/// Pins the user's zone far from UTC so "today" visibly comes from it.
async fn setup() -> (Web, Auth, jiff::civil::Date) {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    raw(&db_path(&a.dir))
        .execute("UPDATE users SET timezone = ?1", [ZONE])
        .unwrap();
    let t = today(ZONE).unwrap();
    (a, au, t)
}

async fn page(a: &Web, au: &Auth, q: &str) -> String {
    let res = get_as(a, &format!("/today{q}"), au).await;
    assert_eq!(res.status(), StatusCode::OK);
    body(res).await
}

fn on(d: jiff::civil::Date, days: i64) -> Option<String> {
    Some(add_days(d, days).unwrap().to_string())
}

#[tokio::test]
async fn today_sections() {
    let (a, au, t) = setup().await;
    mk(&a, "CAT", "late one", |n| n.due_date = on(t, -1)).await;
    mk(&a, "CAT", "due now", |n| n.due_date = on(t, 0)).await;
    mk(&a, "CAT", "tomorrow one", |n| n.due_date = on(t, 1)).await;
    mk(&a, "CAT", "free one", |_| {}).await;
    let html = page(&a, &au, "").await;
    assert!(section(&html, "overdue").contains("late one"));
    assert!(section(&html, "due-today").contains("due now"));
    assert!(!section(&html, "due-today").contains("tomorrow one"));
    assert!(!section(&html, "overdue").contains("tomorrow one"));
    assert!(section(&html, "ready").contains("free one"));
}

#[tokio::test]
async fn today_excludes_backlog() {
    let (a, au, t) = setup().await;
    mk(&a, "CAT", "idea", |n| {
        n.status = Some(Status::Backlog);
        n.due_date = on(t, -1);
    })
    .await;
    let html = page(&a, &au, "").await;
    assert!(!html.contains("idea"));
}

#[tokio::test]
async fn today_project_filter() {
    let (a, au, _t) = setup().await;
    project(&a.store, "DOG").await;
    mk(&a, "CAT", "cat task", |_| {}).await;
    mk(&a, "DOG", "dog task", |_| {}).await;
    let html = page(&a, &au, "?project=DOG").await;
    assert!(section(&html, "ready").contains("dog task"));
    assert!(!html.contains("cat task"));
    let all = page(&a, &au, "").await;
    assert!(all.contains("cat task") && all.contains("dog task"));
}

#[tokio::test]
async fn today_shows_date_and_zone() {
    let (a, au, t) = setup().await;
    let html = page(&a, &au, "").await;
    assert!(html.contains(&format!("Today is {t} ({ZONE})")), "{html}");
}

#[tokio::test]
async fn today_uses_user_timezone() {
    let (a, au, t) = setup().await;
    mk(&a, "CAT", "zone task", |n| n.due_date = on(t, 0)).await;
    let html = page(&a, &au, "").await;
    assert!(section(&html, "due-today").contains("zone task"));
}

#[tokio::test]
async fn today_unknown_project_is_404() {
    let (a, au, _t) = setup().await;
    let res = get_as(&a, "/today?project=NOPE", &au).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
