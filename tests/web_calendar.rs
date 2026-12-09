mod common;

use axum::http::StatusCode;
use catnap::core::tasks::{NewTask, create_task};
use catnap::core::types::Status;
use common::web::*;
use common::{me, new_task, project};

async fn mk(a: &Web, title: &str, f: impl FnOnce(&mut NewTask)) -> String {
    let mut n = new_task("CAT", title);
    f(&mut n);
    create_task(&a.store, &me(), n).await.unwrap().key
}

async fn due(a: &Web, title: &str, date: &str) -> String {
    let date = date.to_string();
    mk(a, title, move |n| n.due_date = Some(date)).await
}

/// The HTML of one day cell.
fn cell<'a>(html: &'a str, date: &str) -> &'a str {
    let start = html
        .find(&format!(r#"data-date="{date}""#))
        .unwrap_or_else(|| panic!("no cell {date}"));
    let rest = &html[start..];
    &rest[..rest.find("</td>").unwrap()]
}

async fn setup() -> (Web, Auth) {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    (a, au)
}

async fn page(a: &Web, au: &Auth, q: &str) -> String {
    let res = get_as(a, &format!("/p/CAT/calendar{q}"), au).await;
    assert_eq!(res.status(), StatusCode::OK);
    body(res).await
}

#[tokio::test]
async fn calendar_places_task_in_its_day() {
    let (a, au) = setup().await;
    due(&a, "mid month", "2026-12-15").await;
    let html = page(&a, &au, "?month=2026-12").await;
    assert!(cell(&html, "2026-12-15").contains("mid month"));
    assert!(!cell(&html, "2026-12-14").contains("mid month"));
}

#[tokio::test]
async fn calendar_month_edges() {
    let (a, au) = setup().await;
    due(&a, "first day", "2026-12-01").await;
    due(&a, "last day", "2026-12-31").await;
    due(&a, "next year", "2027-01-01").await;
    due(&a, "last month", "2026-11-30").await;
    let html = page(&a, &au, "?month=2026-12").await;
    assert!(cell(&html, "2026-12-01").contains("first day"));
    assert!(cell(&html, "2026-12-31").contains("last day"));
    assert!(!html.contains("next year"));
    assert!(!html.contains("last month"));
}

#[tokio::test]
async fn calendar_leap_day() {
    let (a, au) = setup().await;
    due(&a, "leap", "2028-02-29").await;
    let html = page(&a, &au, "?month=2028-02").await;
    assert!(cell(&html, "2028-02-29").contains("leap"));
}

#[tokio::test]
async fn calendar_next_link_crosses_year() {
    let (a, au) = setup().await;
    let html = page(&a, &au, "?month=2026-12").await;
    assert!(html.contains("/p/CAT/calendar?month=2027-01"));
    assert!(html.contains("/p/CAT/calendar?month=2026-11"));
}

#[tokio::test]
async fn calendar_hides_cancelled_and_backlog() {
    let (a, au) = setup().await;
    mk(&a, "cancelled one", |n| {
        n.due_date = Some("2026-12-10".into());
        n.status = Some(Status::Cancelled);
    })
    .await;
    mk(&a, "backlog one", |n| {
        n.due_date = Some("2026-12-10".into());
        n.status = Some(Status::Backlog);
    })
    .await;
    mk(&a, "done one", |n| {
        n.due_date = Some("2026-12-10".into());
        n.status = Some(Status::Done);
    })
    .await;
    let html = page(&a, &au, "?month=2026-12").await;
    let c = cell(&html, "2026-12-10");
    assert!(!c.contains("cancelled one") && !c.contains("backlog one"));
    assert!(c.contains("<s>") && c.contains("done one"));
}

#[tokio::test]
async fn calendar_overflow_link() {
    let (a, au) = setup().await;
    for i in 0..5 {
        due(&a, &format!("busy {i}"), "2026-12-10").await;
    }
    let html = page(&a, &au, "?month=2026-12").await;
    let c = cell(&html, "2026-12-10");
    assert_eq!(c.matches("busy ").count(), 4);
    assert!(c.contains("+1 more"));
    assert!(c.contains("/p/CAT/list?due_after=2026-12-09&amp;due_before=2026-12-11"));
}

#[tokio::test]
async fn calendar_bad_month_is_422() {
    let (a, au) = setup().await;
    let res = get_as(&a, "/p/CAT/calendar?month=2026-13", &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn calendar_marks_today() {
    let (a, au) = setup().await;
    let html = page(&a, &au, "").await;
    assert_eq!(html.matches(r#"aria-current="date""#).count(), 1);
}

#[tokio::test]
async fn calendar_starts_sunday_and_marks_weekends() {
    let (a, au) = setup().await;
    let html = page(&a, &au, "?month=2026-12").await;
    let head = html.split("<thead>").nth(1).unwrap();
    let head = &head[..head.find("</thead>").unwrap()];
    assert!(
        head.starts_with(r#"<tr><th class="sun">Sun</th><th>Mon</th>"#),
        "{head}"
    );
    assert!(head.contains(r#"<th class="sat">Sat</th></tr>"#), "{head}");
    let first = html.split("<td ").nth(1).unwrap();
    assert!(first.starts_with(r#"data-date="2026-11-29""#), "{first}");
    let sunday = html.split(r#"data-date="2026-12-06""#).nth(1).unwrap();
    assert!(sunday[..sunday.find('>').unwrap()].contains("sun"));
    let saturday = html.split(r#"data-date="2026-12-12""#).nth(1).unwrap();
    assert!(saturday[..saturday.find('>').unwrap()].contains("sat"));
    let weekday = html.split(r#"data-date="2026-12-09""#).nth(1).unwrap();
    let weekday = &weekday[..weekday.find('>').unwrap()];
    assert!(!weekday.contains("sun") && !weekday.contains("sat"));
}
