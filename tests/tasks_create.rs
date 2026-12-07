mod common;

use catnap::core::tasks::{NewTask, Progress, add_comment, create_task, get_task};
use catnap::core::types::{Status, TaskKey};
use catnap::core::{Actor, Ctx};
use common::{db_path, key, me, new_task, project, raw, store};

#[test]
fn task_key_parse() {
    let k = TaskKey::parse("CAT-42").unwrap();
    assert_eq!((k.project.as_str(), k.seq), ("CAT", 42));
    assert_eq!(k.to_string(), "CAT-42");
    for bad in [
        "CAT", "CAT-", "cat-1", "CAT-0", "CAT-x", "C-1", "CAT-1-2", "CAT--1",
    ] {
        assert_eq!(
            TaskKey::parse(bad).unwrap_err().code(),
            "validation",
            "{bad}"
        );
    }
}

#[tokio::test]
async fn keys_sequential_per_project() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    let a = create_task(&s, &me(), new_task("CAT", "a")).await.unwrap();
    let b = create_task(&s, &me(), new_task("CAT", "b")).await.unwrap();
    let c = create_task(&s, &me(), new_task("DOG", "c")).await.unwrap();
    assert_eq!(
        (a.key.as_str(), b.key.as_str(), c.key.as_str()),
        ("CAT-1", "CAT-2", "DOG-1")
    );
    assert!(b.sort_order > a.sort_order);
}

#[tokio::test]
async fn keys_never_reused() {
    let (d, s) = store();
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "a")).await.unwrap();
    create_task(&s, &me(), new_task("CAT", "b")).await.unwrap();
    raw(&db_path(&d))
        .execute("DELETE FROM tasks WHERE seq = 2", [])
        .unwrap();
    let t = create_task(&s, &me(), new_task("CAT", "c")).await.unwrap();
    assert_eq!(t.key, "CAT-3");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creates_unique_keys() {
    let (d, s) = store();
    project(&s, "CAT").await;
    let hs: Vec<_> = (0..20)
        .map(|i| {
            let s = s.clone();
            tokio::spawn(
                async move { create_task(&s, &me(), new_task("CAT", &format!("t{i}"))).await },
            )
        })
        .collect();
    let mut keys = Vec::new();
    for h in hs {
        keys.push(h.await.unwrap().unwrap().key);
    }
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), 20);
    let next: i64 = raw(&db_path(&d))
        .query_row("SELECT next_seq FROM projects WHERE key = 'CAT'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(next, 21);
}

#[tokio::test]
async fn defaults() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    let ctx = Ctx {
        user_id: 1,
        actor: Actor::Agent("bot".into()),
    };
    let t = create_task(&s, &ctx, new_task("CAT", "a")).await.unwrap();
    assert_eq!(t.status, Status::Todo);
    assert_eq!(t.priority, 2);
    assert_eq!(t.revision, 1);
    assert_eq!(t.created_by, "agent:bot");
    assert_eq!(t.project, "CAT");
    assert!(t.parent.is_none() && t.labels.is_empty() && t.subtask_progress.is_none());
}

#[tokio::test]
async fn loose_dates_rejected() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    for bad in [
        "2026-1-5",
        "2026-02-30",
        "20260105",
        "2026-01-05T00:00",
        " 2026-01-05",
    ] {
        let t = NewTask {
            due_date: Some(bad.into()),
            ..new_task("CAT", "a")
        };
        let e = create_task(&s, &me(), t).await.unwrap_err();
        assert_eq!(e.code(), "validation", "{bad}");
        assert!(e.to_string().contains("due_date"), "{e}");
    }
    let t = NewTask {
        start_date: Some("2026-01-05".into()),
        due_date: Some("2026-01-05".into()),
        ..new_task("CAT", "a")
    };
    let t = create_task(&s, &me(), t).await.unwrap();
    assert_eq!(t.due_date.unwrap().to_string(), "2026-01-05");
}

#[tokio::test]
async fn start_after_due_rejected() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    let t = NewTask {
        start_date: Some("2026-01-06".into()),
        due_date: Some("2026-01-05".into()),
        ..new_task("CAT", "a")
    };
    assert_eq!(
        create_task(&s, &me(), t).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn title_body_priority_estimate_bounds() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    let cases = [
        new_task("CAT", ""),
        new_task("CAT", "  "),
        new_task("CAT", &"x".repeat(301)),
        NewTask {
            body: Some("x".repeat(512 * 1024 + 1)),
            ..new_task("CAT", "a")
        },
        NewTask {
            priority: Some(5),
            ..new_task("CAT", "a")
        },
        NewTask {
            estimate_minutes: Some(-1),
            ..new_task("CAT", "a")
        },
    ];
    for t in cases {
        assert_eq!(
            create_task(&s, &me(), t).await.unwrap_err().code(),
            "validation"
        );
    }
    assert!(
        create_task(&s, &me(), new_task("CAT", &"x".repeat(300)))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn unknown_project_not_found() {
    let (_d, s) = store();
    let e = create_task(&s, &me(), new_task("NOPE", "a"))
        .await
        .unwrap_err();
    assert_eq!(e.code(), "not_found");
}

#[tokio::test]
async fn archived_project_rejected() {
    let (d, s) = store();
    project(&s, "CAT").await;
    raw(&db_path(&d))
        .execute("UPDATE projects SET status = 'archived'", [])
        .unwrap();
    let e = create_task(&s, &me(), new_task("CAT", "a"))
        .await
        .unwrap_err();
    assert_eq!(e.code(), "validation");
}

#[tokio::test]
async fn parent_must_be_same_project_and_live() {
    let (d, s) = store();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    create_task(&s, &me(), new_task("CAT", "p")).await.unwrap();
    create_task(&s, &me(), new_task("DOG", "q")).await.unwrap();
    let child = |p: &str| NewTask {
        parent: Some(key(p)),
        ..new_task("CAT", "c")
    };
    assert_eq!(
        create_task(&s, &me(), child("DOG-1"))
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
    assert_eq!(
        create_task(&s, &me(), child("CAT-99"))
            .await
            .unwrap_err()
            .code(),
        "not_found"
    );
    let ok = create_task(&s, &me(), child("CAT-1")).await.unwrap();
    assert_eq!(ok.parent.as_deref(), Some("CAT-1"));
    raw(&db_path(&d))
        .execute("UPDATE tasks SET archived_at = '2026-01-01T00:00:00.000Z' WHERE seq = 1 AND project_id = 1", [])
        .unwrap();
    assert_eq!(
        create_task(&s, &me(), child("CAT-1"))
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
}

#[tokio::test]
async fn labels_created_and_attached() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    let t = NewTask {
        labels: vec!["UI".into(), "ui".into(), " backend ".into()],
        ..new_task("CAT", "a")
    };
    let t = create_task(&s, &me(), t).await.unwrap();
    assert_eq!(t.labels, vec!["backend", "UI"]);
    let u = NewTask {
        labels: vec!["ui".into()],
        ..new_task("CAT", "b")
    };
    assert_eq!(create_task(&s, &me(), u).await.unwrap().labels, vec!["UI"]);
    for bad in ["", "   ", &"x".repeat(51)] {
        let v = NewTask {
            labels: vec![bad.to_string()],
            ..new_task("CAT", "c")
        };
        assert_eq!(
            create_task(&s, &me(), v).await.unwrap_err().code(),
            "validation"
        );
    }
}

#[tokio::test]
async fn subtask_progress() {
    let (d, s) = store();
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "parent"))
        .await
        .unwrap();
    let sub = |status: Status, parent: &str| NewTask {
        parent: Some(key(parent)),
        status: Some(status),
        ..new_task("CAT", "sub")
    };
    create_task(&s, &me(), sub(Status::Done, "CAT-1"))
        .await
        .unwrap(); // CAT-2
    create_task(&s, &me(), sub(Status::Cancelled, "CAT-1"))
        .await
        .unwrap(); // CAT-3
    create_task(&s, &me(), sub(Status::Todo, "CAT-1"))
        .await
        .unwrap(); // CAT-4
    create_task(&s, &me(), sub(Status::Todo, "CAT-2"))
        .await
        .unwrap(); // grandchild
    raw(&db_path(&d))
        .execute(
            "UPDATE tasks SET archived_at = '2026-01-01T00:00:00.000Z' WHERE seq = 4",
            [],
        )
        .unwrap();
    let detail = get_task(&s, &key("CAT-1"), 10, None).await.unwrap();
    assert_eq!(
        detail.task.subtask_progress,
        Some(Progress { done: 1, total: 1 })
    );
    let subs: Vec<_> = detail.subtasks.iter().map(|b| b.key.as_str()).collect();
    assert_eq!(subs, ["CAT-2", "CAT-3"]);
    let leaf = get_task(&s, &key("CAT-3"), 10, None).await.unwrap();
    assert_eq!(leaf.task.subtask_progress, None);
}

#[tokio::test]
async fn get_missing_task() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    let e = get_task(&s, &key("CAT-7"), 10, None).await.unwrap_err();
    assert_eq!(e.code(), "not_found");
    assert_eq!(
        e.to_string(),
        "CAT-7 not found; call list_tasks to find keys"
    );
    let e = get_task(&s, &key("CAT-1"), 101, None).await.unwrap_err();
    assert_eq!(e.code(), "validation");
}

#[tokio::test]
async fn comments_paging() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "a")).await.unwrap();
    for i in 0..15 {
        add_comment(&s, &me(), &key("CAT-1"), format!("c{i}"))
            .await
            .unwrap();
    }
    let first = get_task(&s, &key("CAT-1"), 10, None)
        .await
        .unwrap()
        .comments;
    assert_eq!(first.len(), 10);
    assert_eq!(first[0].body, "c14");
    assert_eq!(first[9].body, "c5");
    let oldest = first[9].id;
    let rest = get_task(&s, &key("CAT-1"), 10, Some(oldest))
        .await
        .unwrap()
        .comments;
    assert_eq!(
        rest.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
        ["c4", "c3", "c2", "c1", "c0"]
    );
}

#[tokio::test]
async fn comment_validation_and_author() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "a")).await.unwrap();
    assert_eq!(
        add_comment(&s, &me(), &key("CAT-1"), " ".into())
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
    assert_eq!(
        add_comment(&s, &me(), &key("CAT-9"), "x".into())
            .await
            .unwrap_err()
            .code(),
        "not_found"
    );
    let ctx = Ctx {
        user_id: 1,
        actor: Actor::Agent("bot".into()),
    };
    let c = add_comment(&s, &ctx, &key("CAT-1"), "hello".into())
        .await
        .unwrap();
    assert_eq!(c.author, "agent:bot");
}

#[tokio::test]
async fn comment_does_not_bump_revision() {
    let (d, s) = store();
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "a")).await.unwrap();
    let c = add_comment(&s, &me(), &key("CAT-1"), "x".into())
        .await
        .unwrap();
    assert_eq!(
        get_task(&s, &key("CAT-1"), 10, None)
            .await
            .unwrap()
            .task
            .revision,
        1
    );
    let (et, eid): (String, i64) = raw(&db_path(&d))
        .query_row(
            "SELECT entity_type, entity_id FROM events ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((et.as_str(), eid), ("comment", c.id));
}

#[tokio::test]
async fn create_writes_one_event() {
    let (d, s) = store();
    project(&s, "CAT").await;
    let t = NewTask {
        labels: vec!["x".into()],
        due_date: Some("2026-03-01".into()),
        ..new_task("CAT", "a")
    };
    create_task(&s, &me(), t).await.unwrap();
    let c = raw(&db_path(&d));
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE entity_type = 'task'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let diff: String = c
        .query_row(
            "SELECT diff FROM events WHERE entity_type = 'task'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let diff: serde_json::Value = serde_json::from_str(&diff).unwrap();
    assert_eq!(diff["title"]["new"], "a");
    assert_eq!(diff["due_date"]["new"], "2026-03-01");
    assert_eq!(diff["labels"]["added"], serde_json::json!(["x"]));
    assert_eq!(diff["revision"]["new"], 1);
}

#[tokio::test]
async fn created_done_has_completed_at() {
    let (_d, s) = store();
    project(&s, "CAT").await;
    let t = NewTask {
        status: Some(Status::Done),
        ..new_task("CAT", "a")
    };
    let t = create_task(&s, &me(), t).await.unwrap();
    assert!(t.completed_at.is_some());
    let todo = create_task(&s, &me(), new_task("CAT", "b")).await.unwrap();
    assert!(todo.completed_at.is_none());
}
