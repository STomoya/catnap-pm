mod common;

use axum::body::Body;
use axum::http::StatusCode;
use common::gh_mock::GhMock;
use common::web::{app, app_with_github, body, get_as, login, post_form, req, send};
use common::{project, raw};

#[tokio::test]
async fn sync_now_off_without_token() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let res = post_form(&a, "/ui/sync", &[("project", "CAT")], &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        body(res)
            .await
            .contains("GitHub sync is off: no token configured")
    );
}

#[tokio::test]
async fn sync_now_runs_and_rate_limits() {
    let m = GhMock::start().await;
    let a = app_with_github(&m.url()).await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    raw(&a.cfg.db_path())
        .execute("UPDATE projects SET default_repo = 'o/r'", [])
        .unwrap();
    m.on("/repos/o/r/issues?", 304, &[], "");
    let res = post_form(&a, "/ui/sync", &[("project", "CAT")], &au).await;
    assert!(body(res).await.contains("Synced 1 repo."));
    assert_eq!(m.requested("/repos/o/r/issues?"), 1);
    let res = post_form(&a, "/ui/sync", &[("project", "CAT")], &au).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(body(res).await.contains("wait"));
}

#[tokio::test]
async fn sync_now_reports_failures() {
    let m = GhMock::start().await;
    let a = app_with_github(&m.url()).await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    raw(&a.cfg.db_path())
        .execute("UPDATE projects SET default_repo = 'o/r'", [])
        .unwrap();
    m.on("/repos/o/r/issues?", 500, &[], "");
    let html = body(post_form(&a, "/ui/sync", &[("project", "CAT")], &au).await).await;
    assert!(html.contains("o/r") && html.contains("500"), "{html}");
}

#[tokio::test]
async fn sync_now_requires_csrf() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let res = send(
        &a,
        req("POST", "/ui/sync")
            .header("cookie", &au.cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("project=CAT"))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn settings_shows_cursor_status() {
    let m = GhMock::start().await;
    let a = app_with_github(&m.url()).await;
    let au = login(&a).await;
    raw(&a.cfg.db_path())
        .execute(
            "INSERT INTO sync_cursors (repo, failures, last_error, last_polled_at) VALUES ('o/r', 2, 'GitHub answered 502', '2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    let html = body(get_as(&a, "/settings", &au).await).await;
    assert!(html.contains("GitHub sync"));
    assert!(
        html.contains("o/r") && html.contains("GitHub answered 502"),
        "{html}"
    );
    let off = app().await;
    let au = login(&off).await;
    let html = body(get_as(&off, "/settings", &au).await).await;
    assert!(html.contains("GitHub sync is off: no token configured"));
}

#[tokio::test]
async fn project_header_has_sync_button() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let html = body(get_as(&a, "/p/CAT/board", &au).await).await;
    assert!(html.contains(r#"hx-post="/ui/sync""#), "{html}");
    assert!(html.contains(r#"name="project" value="CAT""#));
}

#[tokio::test]
async fn htmx_shows_sync_now_wait_message() {
    let a = app().await;
    let au = login(&a).await;
    let html = body(get_as(&a, "/projects", &au).await).await;
    assert!(
        html.contains(r#"{"code":"(409|422|429)","swap":true,"error":false}"#),
        "429 answers must be swapped in"
    );
}
