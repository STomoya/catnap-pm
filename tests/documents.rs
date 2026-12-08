mod common;

use catnap::config::Documents;
use catnap::core::Error;
use catnap::core::documents::{
    DeleteDoc, DocInfo, WriteDoc, delete_document, list_documents, normalize_path, read_document,
    write_document,
};
use catnap::core::store::Store;
use catnap::core::types::ProjectKey;
use common::{db_path, me, project, raw, store};
use tempfile::TempDir;

fn cat() -> ProjectKey {
    ProjectKey::parse("CAT").unwrap()
}

async fn setup() -> (TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    (d, s)
}

async fn w(
    s: &Store,
    lim: &Documents,
    path: &str,
    content: &str,
    rev: Option<i64>,
) -> Result<DocInfo, Error> {
    write_document(
        s,
        &me(),
        lim,
        WriteDoc {
            project: cat(),
            path: path.into(),
            content: content.into(),
            expected_revision: rev,
            note: None,
        },
    )
    .await
}

async fn del(s: &Store, path: &str, rev: Option<i64>) -> Result<DocInfo, Error> {
    delete_document(
        s,
        &me(),
        DeleteDoc {
            project: cat(),
            path: path.into(),
            expected_revision: rev,
            note: None,
        },
    )
    .await
}

fn count(d: &TempDir, sql: &str) -> i64 {
    raw(&db_path(d)).query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn path_rules() {
    for bad in [
        "",
        "/a",
        "a/",
        "a//b",
        "./a",
        "a/./b",
        "a/..",
        "../a",
        ".",
        "..",
        "a\\b",
        "a\0b",
        ".catnap-docs.json",
    ] {
        assert_eq!(
            normalize_path(bad).unwrap_err().code(),
            "validation",
            "{bad:?}"
        );
    }
    assert_eq!(
        normalize_path(&"a".repeat(201)).unwrap_err().code(),
        "validation"
    );
    assert_eq!(normalize_path("spec/SPEC.md").unwrap(), "spec/SPEC.md");
    assert_eq!(normalize_path("Cafe\u{301}.md").unwrap(), "Caf\u{e9}.md");
}

#[tokio::test]
async fn nfd_and_nfc_are_one_document() {
    let (d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "Cafe\u{301}.md", "one", None).await.unwrap();
    let r = read_document(&s, &cat(), "Caf\u{e9}.md".into(), None)
        .await
        .unwrap();
    assert_eq!(r.content, "one");
    w(&s, &lim, "Caf\u{e9}.md", "two", Some(1)).await.unwrap();
    assert_eq!(count(&d, "SELECT count(*) FROM documents"), 1);
}

#[tokio::test]
async fn case_collision_rejected() {
    let (_d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "spec.md", "a", None).await.unwrap();
    let e = w(&s, &lim, "Spec.md", "b", None).await.unwrap_err();
    assert_eq!(e.code(), "validation");
    assert!(e.to_string().contains("spec.md"), "{e}");
    del(&s, "spec.md", None).await.unwrap();
    assert_eq!(
        w(&s, &lim, "SPEC.md", "c", None).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn file_dir_collision_rejected() {
    let (_d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "spec", "file", None).await.unwrap();
    let e = w(&s, &lim, "spec/a.md", "x", None).await.unwrap_err();
    assert_eq!(e.code(), "validation");
    assert!(e.to_string().contains("spec"), "{e}");
    w(&s, &lim, "notes/b.md", "x", None).await.unwrap();
    assert_eq!(
        w(&s, &lim, "notes", "x", None).await.unwrap_err().code(),
        "validation"
    );
    assert_eq!(
        w(&s, &lim, "Notes", "x", None).await.unwrap_err().code(),
        "validation"
    );
    w(&s, &lim, "specs/a.md", "ok: not a prefix of spec", None)
        .await
        .unwrap();
}

#[tokio::test]
async fn retry_identical_is_noop() {
    let (d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "x", None).await.unwrap();
    w(&s, &lim, "a.md", "y", Some(1)).await.unwrap();
    for rev in [None, Some(1), Some(2)] {
        let i = w(&s, &lim, "a.md", "y", rev).await.unwrap();
        assert_eq!(i.revision, 2);
    }
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type='document'"
        ),
        2
    );
}

#[tokio::test]
async fn create_with_revision_not_found() {
    let (_d, s) = setup().await;
    let e = w(&s, &Documents::default(), "a.md", "x", Some(1))
        .await
        .unwrap_err();
    assert_eq!(e.code(), "not_found");
}

#[tokio::test]
async fn overwrite_needs_current_revision() {
    let (_d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "x", None).await.unwrap();
    for rev in [None, Some(2)] {
        let e = w(&s, &lim, "a.md", "y", rev).await.unwrap_err();
        let Error::Conflict {
            current_revision,
            current,
            ..
        } = e
        else {
            panic!("{e:?}")
        };
        assert_eq!(current_revision, 1);
        assert_eq!(current["path"], "a.md");
        assert!(current.get("content").is_none(), "{current}");
    }
}

#[tokio::test]
async fn revive_continues_revision() {
    let (d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "1", None).await.unwrap();
    w(&s, &lim, "a.md", "2", Some(1)).await.unwrap();
    w(&s, &lim, "a.md", "3", Some(2)).await.unwrap();
    del(&s, "a.md", Some(3)).await.unwrap();
    assert_eq!(
        w(&s, &lim, "a.md", "4", Some(2)).await.unwrap_err().code(),
        "conflict"
    );
    let i = w(&s, &lim, "a.md", "4", Some(3)).await.unwrap();
    assert_eq!(i.revision, 4);
    assert!(i.archived_at.is_none());
    del(&s, "a.md", None).await.unwrap();
    let i = w(&s, &lim, "a.md", "4", None).await.unwrap();
    assert_eq!(i.revision, 4);
    let action: String = raw(&db_path(&d))
        .query_row(
            "SELECT action FROM events WHERE entity_type='document' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(action, "revive");
}

#[tokio::test]
async fn history_and_old_revision_read() {
    let (_d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "first", None).await.unwrap();
    w(&s, &lim, "a.md", "second", Some(1)).await.unwrap();
    let old = read_document(&s, &cat(), "a.md".into(), Some(1))
        .await
        .unwrap();
    assert_eq!(old.content, "first");
    assert_eq!(old.info.revision, 1);
    let now = read_document(&s, &cat(), "a.md".into(), None)
        .await
        .unwrap();
    assert_eq!(now.content, "second");
    assert_eq!(
        read_document(&s, &cat(), "a.md".into(), Some(9))
            .await
            .unwrap_err()
            .code(),
        "not_found"
    );
}

#[tokio::test]
async fn keep_versions_and_doc_quota_prune() {
    let (d, s) = setup().await;
    let lim = Documents {
        keep_versions: 2,
        ..Documents::default()
    };
    w(&s, &lim, "a.md", "v1", None).await.unwrap();
    for rev in 1..=4 {
        w(&s, &lim, "a.md", &format!("v{}", rev + 1), Some(rev))
            .await
            .unwrap();
    }
    assert_eq!(count(&d, "SELECT count(*) FROM document_versions"), 2);
    assert_eq!(
        read_document(&s, &cat(), "a.md".into(), Some(1))
            .await
            .unwrap_err()
            .code(),
        "not_found"
    );
    assert!(
        read_document(&s, &cat(), "a.md".into(), Some(4))
            .await
            .is_ok()
    );

    let lim = Documents {
        max_bytes: 10,
        max_total_bytes: 25,
        ..Documents::default()
    };
    w(&s, &lim, "b.md", "0123456789", None).await.unwrap();
    w(&s, &lim, "b.md", "abcdefghij", Some(1)).await.unwrap();
    w(&s, &lim, "b.md", "ABCDEFGHIJ", Some(2)).await.unwrap();
    // current 10 + newest version 10 = 20 <= 25; a second version would make 30.
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM document_versions v JOIN documents x ON x.id = v.document_id WHERE x.path = 'b.md'"
        ),
        1
    );
}

#[tokio::test]
async fn project_quota_prunes_then_rejects() {
    let (d, s) = setup().await;
    let lim = Documents {
        max_bytes: 10,
        max_total_bytes: 100,
        max_project_bytes: 30,
        ..Documents::default()
    };
    w(&s, &lim, "a.md", "aaaaaaaaaa", None).await.unwrap();
    w(&s, &lim, "a.md", "bbbbbbbbbb", Some(1)).await.unwrap(); // 10 current + 10 history
    w(&s, &lim, "b.md", "cccccccccc", None).await.unwrap(); // 30 total
    w(&s, &lim, "c.md", "dddddddddd", None).await.unwrap(); // 40 > 30: prune a.md's version
    assert_eq!(count(&d, "SELECT count(*) FROM document_versions"), 0);
    let e = w(&s, &lim, "d.md", "eeeeeeeeee", None).await.unwrap_err();
    assert_eq!(e.code(), "validation");
    assert!(e.to_string().contains("project storage full"), "{e}");
    assert_eq!(count(&d, "SELECT count(*) FROM documents"), 3);
}

#[tokio::test]
async fn per_version_limit_and_nul_rejected() {
    let (_d, s) = setup().await;
    let lim = Documents {
        max_bytes: 4,
        ..Documents::default()
    };
    let e = w(&s, &lim, "a.md", "12345", None).await.unwrap_err();
    assert_eq!(e.code(), "validation");
    assert!(e.to_string().contains("split"), "{e}");
    assert_eq!(
        w(&s, &lim, "a.md", "a\0b", None).await.unwrap_err().code(),
        "validation"
    );
    w(&s, &lim, "a.md", "\u{e9}\u{e9}", None).await.unwrap();
    assert_eq!(
        w(&s, &lim, "b.md", "\u{e9}\u{e9}\u{e9}", None)
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
}

#[tokio::test]
async fn max_per_project() {
    let (_d, s) = setup().await;
    let lim = Documents {
        max_per_project: 2,
        ..Documents::default()
    };
    w(&s, &lim, "a.md", "x", None).await.unwrap();
    w(&s, &lim, "b.md", "x", None).await.unwrap();
    assert_eq!(
        w(&s, &lim, "c.md", "x", None).await.unwrap_err().code(),
        "validation"
    );
    del(&s, "b.md", None).await.unwrap();
    w(&s, &lim, "c.md", "x", None).await.unwrap();
    assert_eq!(
        w(&s, &lim, "b.md", "x", None).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn events_have_no_content() {
    let (d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "secret-ish content", None)
        .await
        .unwrap();
    write_document(
        &s,
        &me(),
        &lim,
        WriteDoc {
            project: cat(),
            path: "a.md".into(),
            content: "more content".into(),
            expected_revision: Some(1),
            note: Some("why".into()),
        },
    )
    .await
    .unwrap();
    let c = raw(&db_path(&d));
    let mut st = c
        .prepare("SELECT diff, note FROM events WHERE entity_type='document' ORDER BY id")
        .unwrap();
    let rows: Vec<(Option<String>, Option<String>)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 2);
    for (diff, _) in &rows {
        let v: serde_json::Value = serde_json::from_str(diff.as_deref().unwrap()).unwrap();
        for k in v.as_object().unwrap().keys() {
            assert!(k == "revision" || k == "size", "{k}");
        }
        assert!(!diff.as_deref().unwrap().contains("content"));
    }
    assert_eq!(rows[1].1.as_deref(), Some("why"));
}

#[tokio::test]
async fn delete_archived_is_noop() {
    let (d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "x", None).await.unwrap();
    assert_eq!(
        del(&s, "a.md", Some(5)).await.unwrap_err().code(),
        "conflict"
    );
    let first = del(&s, "a.md", Some(1)).await.unwrap();
    assert!(first.archived_at.is_some());
    let again = del(&s, "a.md", None).await.unwrap();
    assert_eq!(again.archived_at, first.archived_at);
    assert_eq!(
        count(&d, "SELECT count(*) FROM events WHERE action='archive'"),
        1
    );
    assert_eq!(
        del(&s, "nope.md", None).await.unwrap_err().code(),
        "not_found"
    );
}

#[tokio::test]
async fn list_filters_prefix_and_archived() {
    let (_d, s) = setup().await;
    let lim = Documents::default();
    for p in ["spec/a.md", "spec/b.md", "notes.md"] {
        w(&s, &lim, p, "x", None).await.unwrap();
    }
    del(&s, "spec/b.md", None).await.unwrap();
    let paths = |v: Vec<DocInfo>| v.into_iter().map(|i| i.path).collect::<Vec<_>>();
    assert_eq!(
        paths(
            list_documents(&s, &cat(), Some("spec/".into()), false)
                .await
                .unwrap()
        ),
        ["spec/a.md"]
    );
    assert_eq!(
        paths(list_documents(&s, &cat(), None, true).await.unwrap()),
        ["notes.md", "spec/a.md", "spec/b.md"]
    );
}

#[tokio::test]
async fn history_lists_versions_newest_first() {
    use catnap::core::documents::{document_history, document_usage};
    let (_d, s) = setup().await;
    let lim = Documents::default();
    w(&s, &lim, "a.md", "one", None).await.unwrap();
    w(&s, &lim, "a.md", "two!", Some(1)).await.unwrap();
    w(&s, &lim, "a.md", "three", Some(2)).await.unwrap();
    let h = document_history(&s, &cat(), "a.md").await.unwrap();
    let revs: Vec<i64> = h.iter().map(|v| v.revision).collect();
    assert_eq!(revs, vec![2, 1], "current revision 3 excluded");
    assert_eq!(h[0].size, 4);
    assert_eq!(h[0].actor, "me");
    assert!(document_history(&s, &cat(), "missing.md").await.is_err());
    let (count, bytes) = document_usage(&s, &cat()).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(bytes, 5 + 4 + 3);
}
