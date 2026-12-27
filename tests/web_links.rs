mod common;

use axum::body::Body;
use axum::http::StatusCode;
use catnap::core::tasks::{create_task, get_task};
use common::gh_mock::GhMock;
use common::web::{Auth, Web, app_with_github, body, get_as, login, post_form, req, send};
use common::{key, me, new_task, project, raw};
use serde_json::json;

async fn setup() -> (GhMock, Web, Auth) {
    let m = GhMock::start().await;
    let a = app_with_github(&m.url()).await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    create_task(&a.store, &me(), new_task("CAT", "one"))
        .await
        .unwrap();
    raw(&a.cfg.db_path())
        .execute("UPDATE projects SET default_repo = 'o/r'", [])
        .unwrap();
    (m, a, au)
}

#[tokio::test]
async fn task_page_lists_links_with_state() {
    let (_m, a, au) = setup().await;
    raw(&a.cfg.db_path())
        .execute_batch(
            "INSERT INTO links (task_id, kind, repo, external_id, external_title, external_state, synced_at)
               VALUES (1, 'pr', 'o/r', '7', 'Fix login', 'merged', '2026-12-01T00:00:00.000Z');
             INSERT INTO links (task_id, kind, repo, external_id, source, synced_at)
               VALUES (1, 'pr', 'o/r', '8', 'branch', '2026-12-01T00:00:00.000Z');
             INSERT INTO links (task_id, kind, repo, external_id, source, dismissed_at)
               VALUES (1, 'pr', 'o/r', '9', 'pr_body', '2026-12-01T00:00:00.000Z');",
        )
        .unwrap();
    let html = body(get_as(&a, "/t/CAT-1", &au).await).await;
    assert!(html.contains("o/r#7"), "{html}");
    assert!(html.contains("Fix login"));
    assert!(html.contains("linked PR merged"));
    assert!(html.contains("auto: branch"));
    assert!(!html.contains("o/r#9"));
    assert!(html.contains(r#"action="/ui/tasks/CAT-1/links""#));
    assert!(html.contains(r#"placeholder="o/r""#));
}

#[tokio::test]
async fn add_link_form_creates_link() {
    let (m, a, au) = setup().await;
    m.json(
        "/repos/o/r/issues/3",
        json!({"number":3,"title":"Bug","state":"open","html_url":"u3"}),
    );
    let res = post_form(
        &a,
        "/ui/tasks/CAT-1/links",
        &[("kind", "issue"), ("ref", "3"), ("repo", "")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/t/CAT-1#links");
    let links = get_task(&a.store, &key("CAT-1"), 0, None)
        .await
        .unwrap()
        .links;
    assert_eq!(links[0].title.as_deref(), Some("Bug"));
}

#[tokio::test]
async fn add_link_unsynced_shows_not_synced() {
    let (m, a, au) = setup().await;
    m.on("/repos/o/r/issues/3", 503, &[], "");
    post_form(
        &a,
        "/ui/tasks/CAT-1/links",
        &[("kind", "issue"), ("ref", "3"), ("repo", "")],
        &au,
    )
    .await;
    let html = body(get_as(&a, "/t/CAT-1", &au).await).await;
    assert!(html.contains("not synced"), "{html}");
}

#[tokio::test]
async fn add_link_validation_error_shown() {
    let (m, a, au) = setup().await;
    m.on("/repos/o/r/commits/abcdef1", 503, &[], "");
    let res = post_form(
        &a,
        "/ui/tasks/CAT-1/links",
        &[("kind", "commit"), ("ref", "abcdef1"), ("repo", "")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body(res).await.contains("40-character"));
}

#[tokio::test]
async fn remove_link_routes() {
    let (_m, a, au) = setup().await;
    raw(&a.cfg.db_path())
        .execute_batch(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/r', '3');
             INSERT INTO links (task_id, kind, repo, external_id, source) VALUES (1, 'pr', 'o/r', '8', 'branch');",
        )
        .unwrap();
    for id in ["1", "2"] {
        let res = post_form(
            &a,
            &format!("/ui/links/{id}/remove"),
            &[("task", "CAT-1")],
            &au,
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/t/CAT-1#links");
    }
    let c = raw(&a.cfg.db_path());
    let n: i64 = c
        .query_row("SELECT count(*) FROM links", [], |r| r.get(0))
        .unwrap();
    let dismissed: i64 = c
        .query_row(
            "SELECT count(*) FROM links WHERE dismissed_at IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((n, dismissed), (1, 1));
}

#[tokio::test]
async fn link_routes_require_csrf() {
    let (_m, a, au) = setup().await;
    let res = send(
        &a,
        req("POST", "/ui/tasks/CAT-1/links")
            .header("cookie", &au.cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("kind=issue&ref=3&repo="))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(
        get_task(&a.store, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .links
            .is_empty()
    );
}

#[tokio::test]
async fn link_title_is_escaped() {
    let (_m, a, au) = setup().await;
    raw(&a.cfg.db_path())
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id, external_title, synced_at)
             VALUES (1, 'issue', 'o/r', '3', '<script>x</script>', '2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    let html = body(get_as(&a, "/t/CAT-1", &au).await).await;
    assert!(
        html.contains("&lt;script&gt;x&lt;/script&gt;") || html.contains("&#60;script&#62;"),
        "escaped"
    );
    assert!(!html.contains("<script>x</script>"));
}

#[tokio::test]
async fn only_https_link_urls_are_clickable() {
    let (_m, a, au) = setup().await;
    raw(&a.cfg.db_path())
        .execute_batch(
            "INSERT INTO links (task_id, kind, repo, external_id, url, synced_at)
               VALUES (1, 'issue', 'o/r', '3', 'javascript:alert(1)', '2026-12-01T00:00:00.000Z');
             INSERT INTO links (task_id, kind, repo, external_id, url, synced_at)
               VALUES (1, 'issue', 'o/r', '4', 'https://github.com/o/r/issues/4', '2026-12-01T00:00:00.000Z');",
        )
        .unwrap();
    let html = body(get_as(&a, "/t/CAT-1", &au).await).await;
    assert!(!html.contains("javascript:alert"), "{html}");
    assert!(html.contains(
        r#"href="https://github.com/o/r/issues/4" target="_blank" rel="noopener noreferrer""#
    ));
}
