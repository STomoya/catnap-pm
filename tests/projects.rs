mod common;

use catnap::core::Error;
use catnap::core::projects::{
    NewProject, ProjectStatus, create_project, get_project, list_projects,
};
use catnap::core::store::Store;
use catnap::core::types::ProjectKey;
use common::{db_path, me, raw, store};

fn np(key: &str) -> NewProject {
    NewProject {
        key: key.into(),
        name: format!("Project {key}"),
        description: None,
        default_repo: None,
    }
}

async fn create(s: &Store, p: NewProject) -> Result<catnap::core::projects::Project, Error> {
    create_project(s, &me(), p).await
}

#[tokio::test]
async fn create_then_get() {
    let (_d, s) = store();
    let p = create(
        &s,
        NewProject {
            description: Some("desc".into()),
            default_repo: Some("owner/repo.rs".into()),
            ..np("CAT")
        },
    )
    .await
    .unwrap();
    assert_eq!(p.key, "CAT");
    assert_eq!(p.status, ProjectStatus::Active);
    let g = get_project(&s, &ProjectKey::parse("CAT").unwrap())
        .await
        .unwrap();
    assert_eq!(g.name, "Project CAT");
    assert_eq!(g.description, "desc");
    assert_eq!(g.default_repo.as_deref(), Some("owner/repo.rs"));
    assert_eq!(g.open_tasks, 0);
}

#[tokio::test]
async fn get_missing_is_not_found() {
    let (_d, s) = store();
    let e = get_project(&s, &ProjectKey::parse("NOPE").unwrap())
        .await
        .unwrap_err();
    assert_eq!(e.code(), "not_found");
    assert!(e.to_string().contains("list_projects"));
}

#[tokio::test]
async fn duplicate_key_rejected() {
    let (_d, s) = store();
    create(&s, np("CAT")).await.unwrap();
    let e = create(&s, np("CAT")).await.unwrap_err();
    assert_eq!(e.code(), "validation");
    assert!(e.to_string().contains("CAT"));
}

#[tokio::test]
async fn bad_key_rejected() {
    let (_d, s) = store();
    for k in ["c", "C", "1AB", "ABCDEFGHIJK", "AB-C", "ab"] {
        assert_eq!(
            create(&s, np(k)).await.unwrap_err().code(),
            "validation",
            "{k}"
        );
    }
    assert!(create(&s, np("A1")).await.is_ok());
    assert!(create(&s, np("ABCDEFGHIJ")).await.is_ok());
}

#[tokio::test]
async fn bad_repo_rejected() {
    let (_d, s) = store();
    // `.` and `..` parts would let the URL escape `/repos/` once dot segments are resolved.
    for r in [
        "noslash", "a/b/c", "/b", "a/", "a b/c", "o/r!", "../..", "a/..", "./b", "a/.",
    ] {
        let p = NewProject {
            default_repo: Some(r.into()),
            ..np("CAT")
        };
        assert_eq!(create(&s, p).await.unwrap_err().code(), "validation", "{r}");
    }
}

#[tokio::test]
async fn name_and_description_bounds() {
    let (_d, s) = store();
    for name in ["".to_string(), "   ".to_string(), "x".repeat(201)] {
        let p = NewProject { name, ..np("CAT") };
        assert_eq!(create(&s, p).await.unwrap_err().code(), "validation");
    }
    let p = NewProject {
        description: Some("x".repeat(65_537)),
        ..np("CAT")
    };
    assert_eq!(create(&s, p).await.unwrap_err().code(), "validation");
    let p = NewProject {
        name: "x".repeat(200),
        ..np("CAT")
    };
    assert!(create(&s, p).await.is_ok());
}

#[tokio::test]
async fn create_writes_event() {
    let (d, s) = store();
    let p = create(&s, np("CAT")).await.unwrap();
    let (et, eid, action, actor, diff): (String, i64, String, String, String) = raw(&db_path(&d))
        .query_row(
            "SELECT entity_type, entity_id, action, actor, diff FROM events",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (et.as_str(), eid, action.as_str(), actor.as_str()),
        ("project", p.id, "create", "me")
    );
    let diff: serde_json::Value = serde_json::from_str(&diff).unwrap();
    assert_eq!(diff["key"]["new"], "CAT");
    assert_eq!(diff["name"]["new"], "Project CAT");
}

#[tokio::test]
async fn list_filters_status_and_counts_open_tasks() {
    let (d, s) = store();
    let a = create(&s, np("AAA")).await.unwrap();
    create(&s, np("BBB")).await.unwrap();
    let c = raw(&db_path(&d));
    c.execute(
        "UPDATE projects SET status = 'archived' WHERE key = 'BBB'",
        [],
    )
    .unwrap();
    for (seq, status, archived) in [
        (1, "todo", None),
        (2, "doing", None),
        (3, "blocked", None),
        (4, "done", None),
        (5, "backlog", None),
        (6, "todo", Some("2026-01-01T00:00:00.000Z")),
    ] {
        c.execute(
            "INSERT INTO tasks(project_id, seq, title, status, archived_at) VALUES (?1, ?2, 't', ?3, ?4)",
            rusqlite::params![a.id, seq, status, archived],
        )
        .unwrap();
    }
    let active = list_projects(&s, ProjectStatus::Active).await.unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].key, "AAA");
    assert_eq!(active[0].open_tasks, 3);
    let archived = list_projects(&s, ProjectStatus::Archived).await.unwrap();
    assert_eq!(
        archived.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(),
        ["BBB"]
    );
}
