mod common;

use catnap::core::Error;
use catnap::core::projects::{ProjectPatch, get_project, update_project};
use catnap::core::types::ProjectKey;
use common::{db_path, me, project, raw, store};

fn cat() -> ProjectKey {
    ProjectKey::parse("CAT").unwrap()
}

fn last_diff(d: &tempfile::TempDir) -> (i64, String) {
    raw(&db_path(d))
        .query_row(
            "SELECT count(*), coalesce(max(diff), '') FROM events WHERE entity_type = 'project' AND action = 'update'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

#[tokio::test]
async fn update_changes_default_repo_with_event() {
    let (d, s) = store();
    project(&s, "CAT").await;
    let p = ProjectPatch {
        default_repo: Some(Some("o/r".into())),
        ..Default::default()
    };
    let out = update_project(&s, &me(), &cat(), p).await.unwrap();
    assert_eq!(out.default_repo.as_deref(), Some("o/r"));
    assert_eq!(
        get_project(&s, &cat())
            .await
            .unwrap()
            .default_repo
            .as_deref(),
        Some("o/r")
    );
    let (n, diff) = last_diff(&d);
    assert_eq!(n, 1);
    let v: serde_json::Value = serde_json::from_str(&diff).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"default_repo": {"old": null, "new": "o/r"}})
    );
    let p = ProjectPatch {
        name: Some("Cats".into()),
        description: Some("All cats".into()),
        default_repo: Some(None),
    };
    let out = update_project(&s, &me(), &cat(), p).await.unwrap();
    assert_eq!(
        (
            out.name.as_str(),
            out.description.as_str(),
            out.default_repo
        ),
        ("Cats", "All cats", None)
    );
}

#[tokio::test]
async fn bad_input_is_validation() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    for p in [
        ProjectPatch {
            default_repo: Some(Some("not a repo".into())),
            ..Default::default()
        },
        ProjectPatch {
            name: Some("  ".into()),
            ..Default::default()
        },
    ] {
        assert!(matches!(
            update_project(&s, &me(), &cat(), p).await,
            Err(Error::Validation(_))
        ));
    }
}

#[tokio::test]
async fn noop_writes_no_event() {
    let (d, s) = store();
    project(&s, "CAT").await;
    let name = get_project(&s, &cat()).await.unwrap().name;
    let p = ProjectPatch {
        name: Some(name),
        default_repo: Some(None),
        ..Default::default()
    };
    update_project(&s, &me(), &cat(), p).await.unwrap();
    assert_eq!(last_diff(&d).0, 0);
}

#[tokio::test]
async fn unknown_project_not_found() {
    let (_d, s) = store();
    let p = ProjectPatch::default();
    assert!(matches!(
        update_project(&s, &me(), &cat(), p).await,
        Err(Error::NotFound(_))
    ));
}
