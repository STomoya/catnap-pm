mod common;

use axum::body::Body;
use axum::http::StatusCode;
use catnap::core::projects::get_project;
use catnap::core::types::ProjectKey;
use common::web::{app, body, get_as, login, post_form, req, send};

fn cat() -> ProjectKey {
    ProjectKey::parse("CAT").unwrap()
}

#[tokio::test]
async fn create_form_sets_default_repo() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(
        &a,
        "/projects",
        &[("key", "CAT"), ("name", "Cats"), ("default_repo", "o/r")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        get_project(&a.store, &cat())
            .await
            .unwrap()
            .default_repo
            .as_deref(),
        Some("o/r")
    );
    let page = body(get_as(&a, "/projects", &au).await).await;
    assert!(
        page.contains(r#"name="default_repo""#),
        "create form has the field"
    );
}

#[tokio::test]
async fn settings_page_edits_and_clears_repo() {
    let a = app().await;
    let au = login(&a).await;
    post_form(&a, "/projects", &[("key", "CAT"), ("name", "Cats")], &au).await;
    let page = body(get_as(&a, "/p/CAT/settings", &au).await).await;
    assert!(page.contains(r#"action="/ui/projects/CAT""#), "{page}");
    assert!(page.contains(r#"href="/p/CAT/settings""#));
    let res = post_form(
        &a,
        "/ui/projects/CAT",
        &[
            ("name", "Cats 2"),
            ("description", "d"),
            ("default_repo", "o/r"),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/p/CAT/settings");
    let p = get_project(&a.store, &cat()).await.unwrap();
    assert_eq!(
        (p.name.as_str(), p.default_repo.as_deref()),
        ("Cats 2", Some("o/r"))
    );
    let page = body(get_as(&a, "/p/CAT/settings", &au).await).await;
    assert!(page.contains(r#"value="o/r""#), "{page}");
    post_form(
        &a,
        "/ui/projects/CAT",
        &[
            ("name", "Cats 2"),
            ("description", "d"),
            ("default_repo", ""),
        ],
        &au,
    )
    .await;
    assert_eq!(
        get_project(&a.store, &cat()).await.unwrap().default_repo,
        None
    );
}

#[tokio::test]
async fn settings_bad_repo_shows_message() {
    let a = app().await;
    let au = login(&a).await;
    post_form(&a, "/projects", &[("key", "CAT"), ("name", "Cats")], &au).await;
    let res = post_form(
        &a,
        "/ui/projects/CAT",
        &[
            ("name", "Cats"),
            ("description", ""),
            ("default_repo", "nope"),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body(res).await.contains("owner/repo"));
}

#[tokio::test]
async fn settings_requires_csrf() {
    let a = app().await;
    let au = login(&a).await;
    post_form(&a, "/projects", &[("key", "CAT"), ("name", "Cats")], &au).await;
    let res = send(
        &a,
        req("POST", "/ui/projects/CAT")
            .header("cookie", &au.cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("name=X&description=&default_repo=o%2Fr"))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        get_project(&a.store, &cat()).await.unwrap().default_repo,
        None
    );
}

#[tokio::test]
async fn description_line_breaks_are_stored_as_lf() {
    let a = app().await;
    let au = login(&a).await;
    post_form(
        &a,
        "/projects",
        &[("key", "CAT"), ("name", "Cats"), ("description", "a\r\nb")],
        &au,
    )
    .await;
    assert_eq!(
        get_project(&a.store, &cat()).await.unwrap().description,
        "a\nb"
    );
    post_form(
        &a,
        "/ui/projects/CAT",
        &[
            ("name", "Cats"),
            ("description", "c\r\nd"),
            ("default_repo", ""),
        ],
        &au,
    )
    .await;
    assert_eq!(
        get_project(&a.store, &cat()).await.unwrap().description,
        "c\nd"
    );
}
