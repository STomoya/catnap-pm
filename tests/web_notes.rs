mod common;

use axum::body::Body;
use axum::http::StatusCode;
use catnap::core::notes::{self, SaveNote};
use common::web::*;
use common::{db_path, me, raw};
use serde_json::{Value, json};

fn fake_token() -> String {
    ["gh", "p_", "aB3dE5gH7jK9mN1pQ2sT4vW6yZ8aB3dE5gH7j"].concat()
}

async fn json_body(res: axum::http::Response<Body>) -> Value {
    serde_json::from_str(&body(res).await).unwrap()
}

async fn new_note(a: &Web, au: &Auth, title: &str, text: &str) -> Value {
    let res = send_json(
        a,
        "POST",
        "/ui/notes",
        &json!({"title": title, "body": text, "tags": ["snip"], "pinned": false}),
        au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    json_body(res).await
}

#[tokio::test]
async fn notes_pages_no_store() {
    let a = app().await;
    let au = login(&a).await;
    let n = new_note(&a, &au, "N", "x").await;
    let id = n["id"].as_i64().unwrap();
    let gets = [
        "/notes".to_string(),
        format!("/notes?id={id}"),
        "/notes?trash=1".into(),
        "/clipboard".into(),
        "/ui/clipboard/rev".into(),
    ];
    for path in gets {
        let res = get_as(&a, &path, &au).await;
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        assert_eq!(header(&res, "cache-control"), "no-store", "{path}");
    }
    let writes = [
        send_json(&a, "PUT", &format!("/ui/notes/{id}"), &json!({"title": "N", "body": "y", "tags": [], "pinned": false, "expected_revision": 1}), &au).await,
        send_json(&a, "PUT", "/ui/clipboard", &json!({"body": "c"}), &au).await,
        post_form(&a, "/ui/notes/preview", &[("body", "# hi")], &au).await,
        post_form(&a, &format!("/ui/notes/{id}/archive"), &[], &au).await,
        post_form(&a, &format!("/ui/notes/{id}/restore"), &[], &au).await,
        post_form(&a, "/ui/clipboard/clear", &[], &au).await,
    ];
    for (i, res) in writes.into_iter().enumerate() {
        assert!(
            res.status().is_success() || res.status().is_redirection(),
            "write {i}: {}",
            res.status()
        );
        assert_eq!(header(&res, "cache-control"), "no-store", "write {i}");
    }
}

#[tokio::test]
async fn create_note_json_and_render_with_copy_button() {
    let a = app().await;
    let au = login(&a).await;
    let n = new_note(&a, &au, "Shell", "```sh\nls -la\n```\n").await;
    assert_eq!(n["title"], "Shell");
    assert_eq!(n["revision"], 1);
    let html = body(get_as(&a, &format!("/notes?id={}", n["id"]), &au).await).await;
    assert!(html.contains("data-copy"), "copy button on code blocks");
    assert!(html.contains("ls -la"));
    assert!(html.contains("Not for secrets: stored as plain text."));
    let list = body(get_as(&a, "/notes", &au).await).await;
    assert!(list.contains("Shell") && list.contains("Not for secrets: stored as plain text."));
    assert!(!list.contains("style="));
}

#[tokio::test]
async fn preview_renders_markdown() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(
        &a,
        "/ui/notes/preview",
        &[("body", "**bold** <script>x</script>")],
        &au,
    )
    .await;
    let html = body(res).await;
    assert!(html.contains("<strong>bold</strong>") && !html.contains("<script>"));
}

#[tokio::test]
async fn note_save_secret_returns_patterns_not_text() {
    let a = app().await;
    let au = login(&a).await;
    let token = fake_token();
    let res = send_json(
        &a,
        "POST",
        "/ui/notes",
        &json!({"title": "Keys", "body": format!("t={token}")}),
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let text = body(res).await;
    assert!(!text.contains(&token[4..]), "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["error"], "secret_suspected");
    assert_eq!(v["patterns"], json!(["GitHub token"]));
}

#[tokio::test]
async fn save_anyway_with_confirm() {
    let a = app().await;
    let au = login(&a).await;
    let res = send_json(
        &a,
        "POST",
        "/ui/notes",
        &json!({"title": "Keys", "body": fake_token(), "confirm_secret": true}),
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = send_json(
        &a,
        "PUT",
        "/ui/clipboard",
        &json!({"body": fake_token()}),
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let res = send_json(
        &a,
        "PUT",
        "/ui/clipboard",
        &json!({"body": fake_token(), "confirm_secret": true}),
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn note_conflict_json_409() {
    let a = app().await;
    let au = login(&a).await;
    let n = new_note(&a, &au, "N", "one").await;
    let id = n["id"].as_i64().unwrap();
    let put = |text: &str| json!({"title": "N", "body": text, "tags": ["snip"], "pinned": false, "expected_revision": 1});
    assert_eq!(
        send_json(&a, "PUT", &format!("/ui/notes/{id}"), &put("two"), &au)
            .await
            .status(),
        StatusCode::OK
    );
    let res = send_json(&a, "PUT", &format!("/ui/notes/{id}"), &put("stale"), &au).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let v = json_body(res).await;
    assert_eq!(v["error"], "conflict");
    assert_eq!(v["current_revision"], 2);
    assert_eq!(v["current"]["body"], "two");
}

#[tokio::test]
async fn trash_and_restore() {
    let a = app().await;
    let au = login(&a).await;
    let n = new_note(&a, &au, "Bin me", "x").await;
    let id = n["id"].as_i64().unwrap();
    let res = post_form(&a, &format!("/ui/notes/{id}/archive"), &[], &au).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(
        !body(get_as(&a, "/notes", &au).await)
            .await
            .contains("Bin me")
    );
    assert!(
        body(get_as(&a, "/notes?trash=1", &au).await)
            .await
            .contains("Bin me")
    );
    post_form(&a, &format!("/ui/notes/{id}/restore"), &[], &au).await;
    assert!(
        body(get_as(&a, "/notes", &au).await)
            .await
            .contains("Bin me")
    );
}

#[tokio::test]
async fn note_version_restore() {
    let a = app().await;
    let au = login(&a).await;
    let n = new_note(&a, &au, "N", "first").await;
    let id = n["id"].as_i64().unwrap();
    send_json(&a, "PUT", &format!("/ui/notes/{id}"), &json!({"title": "N", "body": "second", "tags": [], "pinned": false, "expected_revision": 1}), &au).await;
    let html = body(get_as(&a, &format!("/notes?id={id}"), &au).await).await;
    assert!(
        html.contains(&format!("/ui/notes/{id}/versions/1/restore")),
        "{html}"
    );
    let res = post_form(
        &a,
        &format!("/ui/notes/{id}/versions/1/restore"),
        &[("revision", "2")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        notes::get_note(&a.store, &me(), id).await.unwrap().body,
        "first"
    );
}

#[tokio::test]
async fn clipboard_page_has_warning_and_clear() {
    let a = app().await;
    let au = login(&a).await;
    notes::save_clipboard(
        &a.store,
        &a.cfg.notes,
        &me(),
        "from the phone <b>".into(),
        false,
    )
    .await
    .unwrap();
    let html = body(get_as(&a, "/clipboard", &au).await).await;
    assert!(html.contains("Not for secrets: stored as plain text."));
    assert!(
        html.contains("from the phone &lt;b&gt;") || html.contains("from the phone &#60;b&#62;"),
        "{html}"
    );
    assert!(html.contains("/ui/clipboard/clear") && html.contains(r#"name="keep_history""#));
}

#[tokio::test]
async fn clipboard_put_last_write_wins() {
    let a = app().await;
    let au = login(&a).await;
    for text in ["laptop", "phone"] {
        let res = send_json(&a, "PUT", "/ui/clipboard", &json!({"body": text}), &au).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let c = notes::get_clipboard(&a.store, &me()).await.unwrap();
    assert_eq!(c.body, "phone");
    let exact = "日本語 🐱\r\n  trailing  \r\n";
    send_json(&a, "PUT", "/ui/clipboard", &json!({"body": exact}), &au).await;
    assert_eq!(
        notes::get_clipboard(&a.store, &me()).await.unwrap().body,
        exact
    );
}

#[tokio::test]
async fn clipboard_rev_endpoint() {
    let a = app().await;
    let au = login(&a).await;
    let v = json_body(get_as(&a, "/ui/clipboard/rev", &au).await).await;
    let before = v["revision"].as_i64().unwrap();
    send_json(&a, "PUT", "/ui/clipboard", &json!({"body": "new"}), &au).await;
    let v = json_body(get_as(&a, "/ui/clipboard/rev", &au).await).await;
    assert_eq!(v["revision"].as_i64().unwrap(), before + 1);
    assert!(
        v.get("body").is_none(),
        "the freshness check never carries the text"
    );
}

#[tokio::test]
async fn clear_keep_history_checkbox() {
    let a = app().await;
    let au = login(&a).await;
    let versions = || -> i64 {
        raw(&db_path(&a.dir))
            .query_row("SELECT count(*) FROM note_versions", [], |r| r.get(0))
            .unwrap()
    };
    send_json(&a, "PUT", "/ui/clipboard", &json!({"body": "one"}), &au).await;
    send_json(&a, "PUT", "/ui/clipboard", &json!({"body": "two"}), &au).await;
    let res = post_form(&a, "/ui/clipboard/clear", &[("keep_history", "1")], &au).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(versions(), 3);
    post_form(&a, "/ui/clipboard/clear", &[], &au).await;
    assert_eq!(versions(), 0);
    assert_eq!(
        notes::get_clipboard(&a.store, &me()).await.unwrap().body,
        ""
    );
}

#[tokio::test]
async fn json_put_without_csrf_is_forbidden() {
    let a = app().await;
    let au = login(&a).await;
    let res = send(
        &a,
        req("PUT", "/ui/clipboard")
            .header("cookie", &au.cookie)
            .header("content-type", "application/json")
            .body(Body::from(json!({"body": "x"}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let _ = SaveNote::default();
}

#[tokio::test]
async fn editors_keep_leading_newline() {
    let a = app().await;
    let au = login(&a).await;
    notes::save_clipboard(&a.store, &a.cfg.notes, &me(), "\nclip".into(), false)
        .await
        .unwrap();
    let html = body(get_as(&a, "/clipboard", &au).await).await;
    assert!(html.contains(">\n\nclip</textarea>"), "{html}");
    let n = new_note(&a, &au, "N", "\nnote").await;
    let html = body(get_as(&a, &format!("/notes?id={}", n["id"]), &au).await).await;
    assert!(html.contains(">\n\nnote</textarea>"), "{html}");
}

#[tokio::test]
async fn trashed_note_hides_version_restore() {
    let a = app().await;
    let au = login(&a).await;
    let n = new_note(&a, &au, "N", "one").await;
    let id = n["id"].as_i64().unwrap();
    send_json(
        &a,
        "PUT",
        &format!("/ui/notes/{id}"),
        &json!({"title": "N", "body": "two", "expected_revision": 1}),
        &au,
    )
    .await;
    post_form(&a, &format!("/ui/notes/{id}/archive"), &[], &au).await;
    let html = body(get_as(&a, &format!("/notes?id={id}"), &au).await).await;
    assert!(html.contains("rev 1"), "history still listed: {html}");
    assert!(!html.contains("/versions/1/restore"), "{html}");
}
