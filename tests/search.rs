mod common;

use catnap::config::Documents;
use catnap::core::documents::{DeleteDoc, WriteDoc, delete_document, write_document};
use catnap::core::search::{Kind, SearchHit, SearchQuery, search};
use catnap::core::store::Store;
use catnap::core::tasks::{self, TaskPatch, update_task};
use catnap::core::types::ProjectKey;
use common::{key, me, new_task, project, store};
use serde_json::json;
use tempfile::TempDir;

fn pk(k: &str) -> ProjectKey {
    ProjectKey::parse(k).unwrap()
}

fn q(query: &str) -> SearchQuery {
    SearchQuery {
        query: query.into(),
        project: None,
        include_archived: false,
        limit: 20,
        kinds: vec![],
    }
}

async fn task(s: &Store, project: &str, title: &str) -> String {
    tasks::create_task(s, &me(), new_task(project, title))
        .await
        .unwrap()
        .key
}

async fn doc(s: &Store, project: &str, path: &str, content: &str) {
    let w = WriteDoc {
        project: pk(project),
        path: path.into(),
        content: content.into(),
        expected_revision: None,
        note: None,
    };
    write_document(s, &me(), &Documents::default(), w)
        .await
        .unwrap();
}

async fn setup() -> (TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    task(&s, "CAT", "Penguin parser").await; // CAT-1
    let k = task(&s, "CAT", "unrelated").await; // CAT-2
    tasks::add_comment(&s, &me(), &key(&k), "a walrus appeared".into())
        .await
        .unwrap();
    doc(&s, "CAT", "notes/otter.md", "about the narwhal").await;
    task(&s, "DOG", "Penguin feeding").await; // DOG-1
    (d, s)
}

fn kinds(hits: &[SearchHit]) -> Vec<Kind> {
    hits.iter().map(|h| h.kind).collect()
}

#[tokio::test]
async fn finds_each_kind() {
    let (_d, s) = setup().await;
    let h = search(&s, q("walrus")).await.unwrap();
    assert_eq!(kinds(&h), [Kind::Comment]);
    assert_eq!(h[0].task.as_deref(), Some("CAT-2"));
    assert!(h[0].comment_id.is_some());
    let h = search(&s, q("narwhal")).await.unwrap();
    assert_eq!(kinds(&h), [Kind::Document]);
    assert_eq!(h[0].path.as_deref(), Some("notes/otter.md"));
    let h = search(&s, q("otter")).await.unwrap();
    assert_eq!(kinds(&h), [Kind::Document]);
    let h = search(&s, q("parser")).await.unwrap();
    assert_eq!(kinds(&h), [Kind::Task]);
    assert_eq!(h[0].task.as_deref(), Some("CAT-1"));
    assert_eq!(h[0].project, "CAT");
    let v = serde_json::to_value(&h[0]).unwrap();
    assert!(
        v.get("path").is_none() && v.get("comment_id").is_none(),
        "{v}"
    );
}

#[tokio::test]
async fn kinds_filter() {
    let (_d, s) = setup().await;
    doc(&s, "CAT", "penguin.md", "penguin facts").await;
    let mut query = q("penguin");
    query.kinds = vec![Kind::Document];
    assert_eq!(kinds(&search(&s, query).await.unwrap()), [Kind::Document]);
    assert_eq!(search(&s, q("penguin")).await.unwrap().len(), 3);
}

#[tokio::test]
async fn project_filter() {
    let (_d, s) = setup().await;
    let mut query = q("penguin");
    query.project = Some(pk("DOG"));
    let h = search(&s, query).await.unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].task.as_deref(), Some("DOG-1"));
}

#[tokio::test]
async fn archived_excluded_unless_asked() {
    let (_d, s) = setup().await;
    for k in ["CAT-1", "CAT-2"] {
        let patch = TaskPatch {
            archived: Some(true),
            ..Default::default()
        };
        update_task(&s, &me(), &key(k), patch).await.unwrap();
    }
    let d = DeleteDoc {
        project: pk("CAT"),
        path: "notes/otter.md".into(),
        expected_revision: None,
        note: None,
    };
    delete_document(&s, &me(), d).await.unwrap();
    for word in ["walrus", "narwhal"] {
        assert!(search(&s, q(word)).await.unwrap().is_empty(), "{word}");
    }
    assert_eq!(search(&s, q("penguin")).await.unwrap().len(), 1);
    let mut query = q("walrus OR narwhal OR parser");
    query.include_archived = true;
    assert_eq!(search(&s, query).await.unwrap().len(), 3);
}

#[tokio::test]
async fn snippet_marks_match() {
    let (_d, s) = setup().await;
    let h = search(&s, q("walrus")).await.unwrap();
    assert!(h[0].snippet.contains("[walrus]"), "{}", h[0].snippet);
}

#[tokio::test]
async fn hostile_search_query() {
    let (_d, s) = setup().await;
    for bad in [
        "\"",
        "*",
        "NEAR(",
        "a OR",
        "((",
        "title:x",
        "\"unterminated",
    ] {
        let r = search(&s, q(bad)).await;
        assert!(r.is_ok(), "{bad}: {r:?}");
    }
    assert_eq!(
        search(&s, q(&"a".repeat(501))).await.unwrap_err().code(),
        "validation"
    );
    assert_eq!(search(&s, q("")).await.unwrap_err().code(), "validation");
    for bad in ["(\u{0}", "a\u{0}b"] {
        assert_eq!(
            search(&s, q(bad)).await.unwrap_err().code(),
            "validation",
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn diacritics_folded() {
    let (_d, s) = setup().await;
    task(&s, "CAT", "Visit the café").await;
    let h = search(&s, q("cafe")).await.unwrap();
    assert_eq!(kinds(&h), [Kind::Task]);
}

#[tokio::test]
async fn limit_respected() {
    let (_d, s) = setup().await;
    for i in 0..5 {
        task(&s, "CAT", &format!("zebra {i}")).await;
    }
    let mut query = q("zebra");
    query.limit = 2;
    assert_eq!(search(&s, query).await.unwrap().len(), 2);
    let mut query = q("zebra");
    query.limit = 51;
    assert_eq!(search(&s, query).await.unwrap_err().code(), "validation");
}

#[tokio::test]
async fn search_via_mcp() {
    use common::mcp::*;
    let (_d, _s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    let (_, v) = call(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"Penguin"}),
    )
    .await;
    tool_ok(&v);
    let (_, v) = call(
        &r,
        &t,
        "search",
        json!({"query":"penguin","kinds":["task"]}),
    )
    .await;
    let res = tool_ok(&v);
    assert_eq!(res["results"][0]["task"], "CAT-1");
    assert_eq!(res["results"][0]["kind"], "task");
}
