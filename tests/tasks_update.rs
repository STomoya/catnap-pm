mod common;

use catnap::core::Error;
use catnap::core::store::Store;
use catnap::core::tasks::{NewTask, TaskPatch, TaskWrite, create_task, get_task, update_task};
use catnap::core::types::Status;
use common::{db_path, key, me, new_task, project, raw, store};
use serde_json::Value;

async fn setup() -> (tempfile::TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    (d, s)
}

async fn mk(s: &Store, t: NewTask) -> String {
    create_task(s, &me(), t).await.unwrap().key
}

async fn upd(s: &Store, k: &str, p: TaskPatch) -> Result<TaskWrite, Error> {
    update_task(s, &me(), &key(k), p).await
}

async fn rev(s: &Store, k: &str) -> i64 {
    get_task(s, &key(k), 0, None).await.unwrap().task.revision
}

fn task_events(d: &tempfile::TempDir) -> Vec<(i64, String, Value, Option<String>, i64)> {
    let c = raw(&db_path(d));
    let mut st = c
        .prepare("SELECT entity_id, action, diff, note, tx_id FROM events WHERE entity_type = 'task' ORDER BY id")
        .unwrap();
    st.query_map([], |r| {
        let diff: String = r.get(2)?;
        Ok((
            r.get(0)?,
            r.get(1)?,
            serde_json::from_str(&diff).unwrap(),
            r.get(3)?,
            r.get(4)?,
        ))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn title(t: &str) -> TaskPatch {
    TaskPatch {
        title: Some(t.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn stale_revision_conflict_changes_nothing() {
    let (d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    upd(&s, "CAT-1", title("b")).await.unwrap();
    let before = task_events(&d).len();
    let e = upd(
        &s,
        "CAT-1",
        TaskPatch {
            expected_revision: Some(1),
            ..title("c")
        },
    )
    .await
    .unwrap_err();
    match e {
        Error::Conflict {
            current_revision,
            current,
            ..
        } => {
            assert_eq!(current_revision, 2);
            assert_eq!(current["title"], "b");
            assert_eq!(current["revision"], 2);
        }
        other => panic!("expected conflict, got {other:?}"),
    }
    assert_eq!(task_events(&d).len(), before);
    assert_eq!(rev(&s, "CAT-1").await, 2);
}

#[tokio::test]
async fn matching_revision_succeeds_and_returns_new_revision() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let w = upd(
        &s,
        "CAT-1",
        TaskPatch {
            expected_revision: Some(1),
            ..title("b")
        },
    )
    .await
    .unwrap();
    assert_eq!((w.task.revision, w.task.title.as_str()), (2, "b"));
}

#[tokio::test]
async fn omitted_revision_last_write_wins_and_bumps() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    upd(&s, "CAT-1", title("b")).await.unwrap();
    let w = upd(&s, "CAT-1", title("c")).await.unwrap();
    assert_eq!(w.task.revision, 3);
}

#[tokio::test]
async fn missing_task_not_found() {
    let (_d, s) = setup().await;
    assert_eq!(
        upd(&s, "CAT-9", title("x")).await.unwrap_err().code(),
        "not_found"
    );
}

#[tokio::test]
async fn add_actual_minutes_requires_expected_revision() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let log = |rev| TaskPatch {
        add_actual_minutes: Some(30),
        expected_revision: rev,
        ..Default::default()
    };
    assert_eq!(
        upd(&s, "CAT-1", log(None)).await.unwrap_err().code(),
        "validation"
    );
    let w = upd(&s, "CAT-1", log(Some(1))).await.unwrap();
    assert_eq!(w.task.actual_minutes, 30);
    let w = upd(&s, "CAT-1", log(Some(2))).await.unwrap();
    assert_eq!(w.task.actual_minutes, 60);
    let zero = TaskPatch {
        add_actual_minutes: Some(0),
        expected_revision: Some(3),
        ..Default::default()
    };
    assert_eq!(
        upd(&s, "CAT-1", zero).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn retried_time_log_conflicts() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let log = || TaskPatch {
        add_actual_minutes: Some(15),
        expected_revision: Some(1),
        ..Default::default()
    };
    upd(&s, "CAT-1", log()).await.unwrap();
    assert_eq!(
        upd(&s, "CAT-1", log()).await.unwrap_err().code(),
        "conflict"
    );
    let t = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().task;
    assert_eq!(t.actual_minutes, 15);
}

#[tokio::test]
async fn noop_patch_no_event_no_bump() {
    let (d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let before = task_events(&d).len();
    let w = upd(&s, "CAT-1", title("a")).await.unwrap();
    assert_eq!(w.task.revision, 1);
    let w = upd(&s, "CAT-1", TaskPatch::default()).await.unwrap();
    assert_eq!(w.task.revision, 1);
    assert_eq!(task_events(&d).len(), before);
    let stale = TaskPatch {
        expected_revision: Some(7),
        ..title("a")
    };
    assert_eq!(
        upd(&s, "CAT-1", stale).await.unwrap_err().code(),
        "conflict"
    );
}

#[tokio::test]
async fn one_sided_date_change_violating_order_rejected() {
    let (_d, s) = setup().await;
    mk(
        &s,
        NewTask {
            start_date: Some("2026-03-10".into()),
            due_date: Some("2026-03-20".into()),
            ..new_task("CAT", "a")
        },
    )
    .await;
    let p = TaskPatch {
        due_date: Some(Some("2026-03-01".into())),
        ..Default::default()
    };
    assert_eq!(upd(&s, "CAT-1", p).await.unwrap_err().code(), "validation");
    let p = TaskPatch {
        start_date: Some(Some("2026-03-21".into())),
        ..Default::default()
    };
    assert_eq!(upd(&s, "CAT-1", p).await.unwrap_err().code(), "validation");
    let p = TaskPatch {
        start_date: Some(Some("2026-3-1".into())),
        ..Default::default()
    };
    let e = upd(&s, "CAT-1", p).await.unwrap_err();
    assert!(e.code() == "validation" && e.to_string().contains("start_date"));
}

#[tokio::test]
async fn clear_date_with_null() {
    let (_d, s) = setup().await;
    mk(
        &s,
        NewTask {
            due_date: Some("2026-03-20".into()),
            ..new_task("CAT", "a")
        },
    )
    .await;
    let p = TaskPatch {
        due_date: Some(None),
        ..Default::default()
    };
    assert_eq!(upd(&s, "CAT-1", p).await.unwrap().task.due_date, None);
}

#[tokio::test]
async fn field_validation() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let cases = [
        title(""),
        title(&"x".repeat(301)),
        TaskPatch {
            priority: Some(9),
            ..Default::default()
        },
        TaskPatch {
            estimate_minutes: Some(Some(-5)),
            ..Default::default()
        },
        TaskPatch {
            labels_add: vec!["x".into()],
            labels_remove: vec!["X".into()],
            ..Default::default()
        },
    ];
    for p in cases {
        assert_eq!(upd(&s, "CAT-1", p).await.unwrap_err().code(), "validation");
    }
}

#[tokio::test]
async fn diff_has_old_new_and_revision() {
    let (d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    upd(
        &s,
        "CAT-1",
        TaskPatch {
            note: Some("renamed for clarity".into()),
            status: Some(Status::Doing),
            ..title("b")
        },
    )
    .await
    .unwrap();
    let ev = task_events(&d);
    let (_, action, diff, note, _) = ev.last().unwrap();
    assert_eq!(action, "update");
    assert_eq!(diff["title"], serde_json::json!({"old": "a", "new": "b"}));
    assert_eq!(
        diff["status"],
        serde_json::json!({"old": "todo", "new": "doing"})
    );
    assert_eq!(diff["revision"], serde_json::json!({"old": 1, "new": 2}));
    assert!(diff.get("body").is_none());
    assert_eq!(note.as_deref(), Some("renamed for clarity"));
}

#[tokio::test]
async fn labels_add_remove_diff() {
    let (d, s) = setup().await;
    mk(
        &s,
        NewTask {
            labels: vec!["y".into()],
            ..new_task("CAT", "a")
        },
    )
    .await;
    let w = upd(
        &s,
        "CAT-1",
        TaskPatch {
            labels_add: vec!["x".into()],
            labels_remove: vec!["Y".into(), "nope".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(w.task.labels, vec!["x"]);
    assert_eq!(w.task.revision, 2);
    let diff = task_events(&d).pop().unwrap().2;
    assert_eq!(
        diff["labels"],
        serde_json::json!({"added": ["x"], "removed": ["y"]})
    );
}

#[tokio::test]
async fn parent_rules() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "root")).await; // CAT-1
    let child = |p: &str| NewTask {
        parent: Some(key(p)),
        ..new_task("CAT", "c")
    };
    mk(&s, child("CAT-1")).await; // CAT-2
    mk(&s, child("CAT-2")).await; // CAT-3
    mk(&s, new_task("DOG", "dog")).await; // DOG-1
    mk(&s, new_task("CAT", "other")).await; // CAT-4
    let to = |p: &str| TaskPatch {
        parent: Some(Some(key(p))),
        ..Default::default()
    };
    assert_eq!(
        upd(&s, "CAT-1", to("CAT-1")).await.unwrap_err().code(),
        "validation"
    );
    assert_eq!(
        upd(&s, "CAT-1", to("CAT-3")).await.unwrap_err().code(),
        "validation"
    );
    assert_eq!(
        upd(&s, "CAT-1", to("DOG-1")).await.unwrap_err().code(),
        "validation"
    );
    upd(
        &s,
        "CAT-4",
        TaskPatch {
            archived: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        upd(&s, "CAT-1", to("CAT-4")).await.unwrap_err().code(),
        "validation"
    );
    let w = upd(&s, "CAT-3", to("CAT-1")).await.unwrap();
    assert_eq!(w.task.parent.as_deref(), Some("CAT-1"));
    let w = upd(
        &s,
        "CAT-3",
        TaskPatch {
            parent: Some(None),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(w.task.parent, None);
}

async fn tree(s: &Store) {
    mk(s, new_task("CAT", "root")).await; // CAT-1
    for parent in ["CAT-1", "CAT-1", "CAT-2"] {
        mk(
            s,
            NewTask {
                parent: Some(key(parent)),
                ..new_task("CAT", "c")
            },
        )
        .await; // CAT-2, CAT-3 under 1; CAT-4 under 2
    }
}

fn archive(on: bool) -> TaskPatch {
    TaskPatch {
        archived: Some(on),
        ..Default::default()
    }
}

#[tokio::test]
async fn archive_cascades_same_timestamp_and_tx() {
    let (d, s) = setup().await;
    tree(&s).await;
    let before = task_events(&d).len();
    let w = upd(&s, "CAT-1", archive(true)).await.unwrap();
    let ts = w.task.archived_at.clone().unwrap();
    let mut changed: Vec<_> = w.changed.iter().map(|b| b.key.clone()).collect();
    changed.sort();
    assert_eq!(changed, ["CAT-2", "CAT-3", "CAT-4"]);
    for k in ["CAT-2", "CAT-3", "CAT-4"] {
        let t = get_task(&s, &key(k), 0, None).await.unwrap().task;
        assert_eq!(t.archived_at.as_deref(), Some(ts.as_str()), "{k}");
        assert_eq!(t.revision, 2, "{k}");
    }
    let ev = &task_events(&d)[before..];
    assert_eq!(ev.len(), 4);
    assert!(ev.iter().all(|e| e.4 == ev[0].4 && e.1 == "archive"));
}

#[tokio::test]
async fn archive_skips_already_archived_descendant() {
    let (_d, s) = setup().await;
    tree(&s).await;
    let first = upd(&s, "CAT-2", archive(true))
        .await
        .unwrap()
        .task
        .archived_at;
    std::thread::sleep(std::time::Duration::from_millis(5));
    let w = upd(&s, "CAT-1", archive(true)).await.unwrap();
    assert_eq!(
        w.changed.iter().map(|b| b.key.as_str()).collect::<Vec<_>>(),
        ["CAT-3"]
    );
    let t2 = get_task(&s, &key("CAT-2"), 0, None).await.unwrap().task;
    assert_eq!(t2.archived_at, first);
    assert_eq!(t2.revision, 2);
}

#[tokio::test]
async fn unarchive_restores_only_cascaded() {
    let (_d, s) = setup().await;
    tree(&s).await;
    upd(&s, "CAT-2", archive(true)).await.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    upd(&s, "CAT-1", archive(true)).await.unwrap();
    let w = upd(&s, "CAT-1", archive(false)).await.unwrap();
    assert_eq!(w.task.archived_at, None);
    assert_eq!(
        w.changed.iter().map(|b| b.key.as_str()).collect::<Vec<_>>(),
        ["CAT-3"]
    );
    assert!(
        get_task(&s, &key("CAT-2"), 0, None)
            .await
            .unwrap()
            .task
            .archived_at
            .is_some()
    );
    assert!(
        get_task(&s, &key("CAT-4"), 0, None)
            .await
            .unwrap()
            .task
            .archived_at
            .is_some()
    );
}

#[tokio::test]
async fn unarchive_child_of_archived_parent_rejected() {
    let (_d, s) = setup().await;
    tree(&s).await;
    upd(&s, "CAT-1", archive(true)).await.unwrap();
    assert_eq!(
        upd(&s, "CAT-2", archive(false)).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn status_done_sets_completed_at_and_back_clears() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let st = |x| TaskPatch {
        status: Some(x),
        ..Default::default()
    };
    upd(&s, "CAT-1", st(Status::Done)).await.unwrap();
    let t = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().task;
    assert!(t.completed_at.is_some());
    let w = upd(&s, "CAT-1", st(Status::Todo)).await.unwrap();
    assert!(w.task.completed_at.is_none());
}

#[tokio::test]
async fn note_limited_to_500_characters() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let with_note = |n: usize, t: &str| TaskPatch {
        note: Some("é".repeat(n)),
        ..title(t)
    };
    assert_eq!(
        upd(&s, "CAT-1", with_note(501, "b"))
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
    assert!(upd(&s, "CAT-1", with_note(500, "c")).await.is_ok());
}

#[tokio::test]
async fn huge_time_log_is_validation_not_overflow() {
    let (_d, s) = setup().await;
    mk(&s, new_task("CAT", "a")).await;
    let log = |m, rev| TaskPatch {
        add_actual_minutes: Some(m),
        expected_revision: Some(rev),
        ..Default::default()
    };
    upd(&s, "CAT-1", log(10, 1)).await.unwrap();
    let e = upd(&s, "CAT-1", log(i64::MAX, 2)).await.unwrap_err();
    assert_eq!(e.code(), "validation", "{e}");
}
