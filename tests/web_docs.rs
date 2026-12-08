mod common;

use axum::http::StatusCode;
use catnap::core::documents::{WriteDoc, read_document, write_document};
use catnap::core::types::ProjectKey;
use common::web::*;
use common::{me, project};

fn cat() -> ProjectKey {
    ProjectKey::parse("CAT").unwrap()
}

async fn doc(a: &Web, path: &str, content: &str, rev: Option<i64>) {
    write_document(
        &a.store,
        &me(),
        &a.cfg.documents,
        WriteDoc {
            project: cat(),
            path: path.into(),
            content: content.into(),
            expected_revision: rev,
            note: None,
        },
    )
    .await
    .unwrap();
}

async fn setup() -> (Web, Auth) {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    (a, au)
}

#[tokio::test]
async fn docs_tree_and_render() {
    let (a, au) = setup().await;
    doc(&a, "spec/SPEC.md", "# Title\n\nsome **bold** text", None).await;
    doc(&a, "notes.txt", "plain", None).await;
    let html = body(get_as(&a, "/p/CAT/docs", &au).await).await;
    assert!(html.contains("spec/SPEC.md") && html.contains("notes.txt"));
    assert!(html.contains("2 / "), "count against the limit: {html}");
    let res = get_as(&a, "/p/CAT/docs?path=spec%2FSPEC.md", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("<strong>bold</strong>"));
    assert!(!html.contains("style="));
    let res = get_as(&a, "/p/CAT/docs?path=missing.md", &au).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn create_and_edit_doc() {
    let (a, au) = setup().await;
    let res = post_form(
        &a,
        "/ui/docs/CAT",
        &[
            ("path", "new.md"),
            ("content", "hello"),
            ("revision", ""),
            ("note", ""),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/p/CAT/docs?path=new.md");
    let html = body(get_as(&a, "/p/CAT/docs/edit?path=new.md", &au).await).await;
    assert!(
        html.contains("hello") && html.contains(r#"name="revision" value="1""#),
        "{html}"
    );
    let res = post_form(
        &a,
        "/ui/docs/CAT",
        &[
            ("path", "new.md"),
            ("content", "hello again"),
            ("revision", "1"),
            ("note", ""),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        read_document(&a.store, &cat(), "new.md".into(), None)
            .await
            .unwrap()
            .content,
        "hello again"
    );
    let res = post_form(
        &a,
        "/ui/docs/CAT",
        &[("path", "../x"), ("content", "x"), ("revision", "")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn doc_edit_conflict_shows_banner() {
    let (a, au) = setup().await;
    doc(&a, "a.md", "one", None).await;
    doc(&a, "a.md", "agent version", Some(1)).await;
    let res = post_form(
        &a,
        "/ui/docs/CAT",
        &[
            ("path", "a.md"),
            ("content", "my stale edit"),
            ("revision", "1"),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let html = body(res).await;
    assert!(html.contains("saved rev 2"), "{html}");
    assert!(html.contains("my stale edit"), "keeps the edit");
    assert!(html.contains("Load"), "{html}");
    assert_eq!(
        read_document(&a.store, &cat(), "a.md".into(), None)
            .await
            .unwrap()
            .content,
        "agent version"
    );
}

#[tokio::test]
async fn doc_restore_version() {
    let (a, au) = setup().await;
    doc(&a, "a.md", "first", None).await;
    doc(&a, "a.md", "second", Some(1)).await;
    let html = body(get_as(&a, "/p/CAT/docs?path=a.md", &au).await).await;
    assert!(html.contains("rev 1"), "history listed: {html}");
    let res = post_form(
        &a,
        "/ui/docs/CAT/restore",
        &[("path", "a.md"), ("rev", "1"), ("revision", "2")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let d = read_document(&a.store, &cat(), "a.md".into(), None)
        .await
        .unwrap();
    assert_eq!((d.content.as_str(), d.info.revision), ("first", 3));
    let res = post_form(
        &a,
        "/ui/docs/CAT/restore",
        &[("path", "a.md"), ("rev", "2"), ("revision", "2")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT, "stale revision");
}

#[tokio::test]
async fn archived_docs_behind_toggle() {
    let (a, au) = setup().await;
    doc(&a, "gone.md", "x", None).await;
    let res = post_form(
        &a,
        "/ui/docs/CAT/archive",
        &[("path", "gone.md"), ("revision", "1")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let html = body(get_as(&a, "/p/CAT/docs", &au).await).await;
    assert!(!html.contains("gone.md"));
    let html = body(get_as(&a, "/p/CAT/docs?archived=1", &au).await).await;
    assert!(html.contains("gone.md"));
}

#[tokio::test]
async fn doc_with_unicode_path_round_trips() {
    let (a, au) = setup().await;
    let path = "設計/メモ 1.md";
    let res = post_form(
        &a,
        "/ui/docs/CAT",
        &[
            ("path", path),
            ("content", "日本語の本文"),
            ("revision", ""),
        ],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let loc = header(&res, "location").to_string();
    assert!(loc.is_ascii(), "location is percent-encoded: {loc}");
    let html = body(get_as(&a, &loc, &au).await).await;
    assert!(html.contains("日本語の本文"), "{html}");
    assert!(html.contains(path));
    let edit = body(get_as(&a, &loc.replace("/docs?", "/docs/edit?"), &au).await).await;
    assert!(edit.contains("日本語の本文"));
}

#[tokio::test]
async fn non_markdown_shown_preformatted() {
    let (a, au) = setup().await;
    doc(&a, "conf.toml", "# not a heading\nkey = 1", None).await;
    doc(&a, "README.MD", "# Upper", None).await;
    let html = body(get_as(&a, "/p/CAT/docs?path=conf.toml", &au).await).await;
    assert!(html.contains(r#"<pre class="plain">"#) && !html.contains("<h1>not a heading"));
    let html = body(get_as(&a, "/p/CAT/docs?path=README.MD", &au).await).await;
    assert!(html.contains("<h1>Upper</h1>"));
}

#[tokio::test]
async fn doc_body_escaped() {
    let (a, au) = setup().await;
    doc(&a, "x.md", "<img src=x onerror=alert(1)>", None).await;
    doc(&a, "y.txt", "<script>alert(1)</script>", None).await;
    let html = body(get_as(&a, "/p/CAT/docs?path=x.md", &au).await).await;
    assert!(!html.contains("<img src=x"));
    assert!(html.contains("&lt;img src=x"), "{html}");
    let html = body(get_as(&a, "/p/CAT/docs?path=y.txt", &au).await).await;
    assert!(!html.contains("<script>alert"));
    assert!(html.contains("&lt;script&gt;"), "{html}");
}

#[tokio::test]
async fn activity_links_document_events() {
    let (a, au) = setup().await;
    doc(&a, "spec/a.md", "x", None).await;
    let html = body(get_as(&a, "/activity", &au).await).await;
    assert!(html.contains("/p/CAT/docs?path=spec%2Fa.md"), "{html}");
}

#[tokio::test]
async fn browser_crlf_save_keeps_lf_and_is_noop() {
    let (a, au) = setup().await;
    doc(&a, "n.md", "a\nb\n", None).await;
    let fields = [
        ("path", "n.md"),
        ("content", "a\r\nb\r\n"),
        ("revision", "1"),
        ("note", ""),
    ];
    assert_eq!(
        post_form(&a, "/ui/docs/CAT", &fields, &au).await.status(),
        StatusCode::SEE_OTHER
    );
    let d = read_document(&a.store, &cat(), "n.md".into(), None)
        .await
        .unwrap();
    assert_eq!((d.content.as_str(), d.info.revision), ("a\nb\n", 1));
}

#[tokio::test]
async fn doc_editor_keeps_leading_newline() {
    let (a, au) = setup().await;
    doc(&a, "n.md", "\nfirst", None).await;
    let html = body(get_as(&a, "/p/CAT/docs/edit?path=n.md", &au).await).await;
    assert!(html.contains(">\n\nfirst</textarea>"), "{html}");
}
