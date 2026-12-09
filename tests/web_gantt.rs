mod common;

use axum::body::Body;
use axum::http::StatusCode;
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::tasks::{self, NewTask, Task, create_task};
use common::web::*;
use common::{key, me, new_task, project};
use serde_json::{Value, json};

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

async fn mk(a: &Web, f: impl FnOnce(&mut NewTask)) -> Task {
    let mut n = new_task("CAT", "t");
    f(&mut n);
    create_task(&a.store, &me(), n).await.unwrap()
}

async fn get_task(a: &Web, k: &str) -> Task {
    tasks::get_task(&a.store, &key(k), 0, None)
        .await
        .unwrap()
        .task
}

/// CAT-1 due 2026-12-10; CAT-2 starts 2026-12-05 and depends on CAT-1, so it is violated.
async fn violated_pair(a: &Web) -> (Task, Task) {
    let t1 = mk(a, |n| n.due_date = Some("2026-12-10".into())).await;
    let k1 = t1.key.clone();
    let t2 = mk(a, |n| {
        n.start_date = Some("2026-12-05".into());
        n.due_date = Some("2026-12-06".into());
        n.depends_on = vec![DepSpec {
            task: key(&k1),
            dep_type: DepType::FinishToStart,
            lag_days: 0,
        }];
    })
    .await;
    (t1, t2)
}

async fn setup() -> (Web, Auth) {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    (a, au)
}

async fn json_of(res: axum::response::Response) -> Value {
    serde_json::from_str(&body(res).await).unwrap()
}

#[tokio::test]
async fn gantt_page_renders_with_scripts_and_strict_csp() {
    let (a, au) = setup().await;
    mk(&a, |n| n.due_date = Some("2026-12-10".into())).await;
    let res = get_as(&a, "/p/CAT/gantt", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(header(&res, "content-security-policy"), CSP);
    let html = body(res).await;
    for s in [
        "/static/vendor/frappe-gantt/frappe-gantt.umd.js",
        "/static/vendor/frappe-gantt/frappe-gantt.css",
        "/static/gantt.js",
        r#"id="gantt" data-project="CAT""#,
    ] {
        assert!(html.contains(s), "{s}");
    }
    let shift = html.split(r#"id="gantt-shift""#).nth(1).unwrap();
    assert!(shift[..shift.find('>').unwrap()].contains("checked"));
}

#[tokio::test]
async fn gantt_page_lists_violations_as_text() {
    let (a, au) = setup().await;
    let (t1, t2) = violated_pair(&a).await;
    let html = body(get_as(&a, "/p/CAT/gantt", &au).await).await;
    let list = html
        .split(r#"class="violations""#)
        .nth(1)
        .expect("violations list");
    assert!(list.contains(&t2.key) && list.contains(&t1.key));
    assert!(list.contains("2026-12-05") && list.contains("2026-12-11"));
}

#[tokio::test]
async fn gantt_page_empty_state() {
    let (a, au) = setup().await;
    mk(&a, |_| {}).await;
    let html = body(get_as(&a, "/p/CAT/gantt", &au).await).await;
    assert!(html.contains("No dated tasks yet"));
    assert!(!html.contains(r#"id="gantt""#));
}

#[tokio::test]
async fn gantt_json_shape() {
    let (a, au) = setup().await;
    let (t1, t2) = violated_pair(&a).await;
    let res = get_as(&a, "/ui/gantt?project=CAT", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = json_of(res).await;
    assert!(v["today"].is_string());
    let tasks = v["tasks"].as_array().unwrap();
    let b = tasks.iter().find(|t| t["id"] == t2.key.as_str()).unwrap();
    assert_eq!(b["start"], "2026-12-05");
    assert_eq!(b["end"], "2026-12-06");
    assert_eq!(b["dependencies"], t1.key.as_str());
    assert_eq!(b["custom_class"], "violated");
    assert_eq!(b["revision"], t2.revision);
    let a1 = tasks.iter().find(|t| t["id"] == t1.key.as_str()).unwrap();
    assert_eq!(a1["custom_class"], "");
    assert_eq!(a1["has_start"], false);
}

#[tokio::test]
async fn gantt_json_escapes_titles() {
    let (a, au) = setup().await;
    mk(&a, |n| {
        n.title = "<img src=x onerror=alert(1)>".into();
        n.due_date = Some("2026-12-10".into());
    })
    .await;
    let v = json_of(get_as(&a, "/ui/gantt?project=CAT", &au).await).await;
    assert_eq!(
        v["tasks"][0]["name_html"],
        "&lt;img src=x onerror=alert(1)&gt;"
    );
}

#[tokio::test]
async fn gantt_patch_moves_dates_and_reports_shift() {
    let (a, au) = setup().await;
    let t1 = mk(&a, |n| n.due_date = Some("2026-12-02".into())).await;
    let k1 = t1.key.clone();
    let t2 = mk(&a, |n| {
        n.start_date = Some("2026-12-03".into());
        n.due_date = Some("2026-12-04".into());
        n.depends_on = vec![DepSpec {
            task: key(&k1),
            dep_type: DepType::FinishToStart,
            lag_days: 0,
        }];
    })
    .await;
    let body = json!({ "revision": t1.revision, "start": "2026-12-05", "end": "2026-12-06", "shift": true });
    let res = send_json(&a, "PATCH", &format!("/ui/gantt/{}", t1.key), &body, &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = json_of(res).await;
    assert_eq!(v["revision"], t1.revision + 1);
    assert!(
        v["changed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == t2.key.as_str())
    );
    assert_eq!(
        get_task(&a, &t1.key).await.due_date,
        Some("2026-12-06".parse().unwrap())
    );
    assert_eq!(
        get_task(&a, &t2.key).await.start_date,
        Some("2026-12-07".parse().unwrap())
    );
}

#[tokio::test]
async fn gantt_patch_stale_revision_is_409() {
    let (a, au) = setup().await;
    let t = mk(&a, |n| n.due_date = Some("2026-12-02".into())).await;
    let body = json!({ "revision": t.revision - 1, "start": "2026-12-05", "end": "2026-12-05", "shift": false });
    let res = send_json(&a, "PATCH", &format!("/ui/gantt/{}", t.key), &body, &au).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(json_of(res).await["error"], "conflict");
    assert_eq!(
        get_task(&a, &t.key).await.due_date,
        Some("2026-12-02".parse().unwrap())
    );
}

#[tokio::test]
async fn gantt_patch_requires_csrf() {
    let (a, au) = setup().await;
    let t = mk(&a, |n| n.due_date = Some("2026-12-02".into())).await;
    let body = json!({ "revision": t.revision, "start": "2026-12-05", "end": "2026-12-05", "shift": false });
    let res = send(
        &a,
        req("PATCH", &format!("/ui/gantt/{}", t.key))
            .header("cookie", &au.cookie)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        get_task(&a, &t.key).await.due_date,
        Some("2026-12-02".parse().unwrap())
    );
}

#[tokio::test]
async fn gantt_baseline_set_and_clear() {
    let (a, au) = setup().await;
    let t = mk(&a, |n| n.due_date = Some("2026-12-02".into())).await;
    let res = post_form(
        &a,
        "/ui/gantt/baseline",
        &[("project", "CAT"), ("action", "set")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/p/CAT/gantt");
    assert_eq!(
        get_task(&a, &t.key).await.baseline_end,
        Some("2026-12-02".parse().unwrap())
    );
    post_form(
        &a,
        "/ui/gantt/baseline",
        &[("project", "CAT"), ("action", "clear")],
        &au,
    )
    .await;
    assert_eq!(get_task(&a, &t.key).await.baseline_end, None);
}

#[tokio::test]
async fn gantt_requires_login() {
    let (a, _au) = setup().await;
    let res = get(&a, "/ui/gantt?project=CAT").await;
    assert_ne!(res.status(), StatusCode::OK);
    let res = get(&a, "/p/CAT/gantt").await;
    assert_ne!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn gantt_json_includes_violations() {
    let (a, au) = setup().await;
    let (t1, t2) = violated_pair(&a).await;
    let v = json_of(get_as(&a, "/ui/gantt?project=CAT", &au).await).await;
    let list = v["violations"].as_array().expect("violations array");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["task"], t2.key.as_str());
    assert_eq!(list[0]["depends_on"], t1.key.as_str());
    assert_eq!(list[0]["field"], "start_date");
    assert_eq!(list[0]["actual"], "2026-12-05");
    assert_eq!(list[0]["required"], "2026-12-11");
    assert_eq!(list[0]["type"], "finish_to_start");
}
