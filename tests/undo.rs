mod common;

use catnap::core::Error;
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::events::{EventQuery, list_events};
use catnap::core::store::Store;
use catnap::core::tasks::{self, NewTask, Task, TaskPatch, create_task, update_task};
use catnap::core::types::{Status, TaskKey};
use catnap::core::undo::undo;
use catnap::core::{Actor, Ctx};
use common::{db_path, me, new_task, project, raw, store};

async fn setup() -> (tempfile::TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    (d, s)
}

fn k(s: &str) -> TaskKey {
    TaskKey::parse(s).unwrap()
}

async fn mk(s: &Store, f: impl FnOnce(&mut NewTask)) -> String {
    let mut n = new_task("CAT", "t");
    f(&mut n);
    create_task(s, &me(), n).await.unwrap().key
}

async fn get(s: &Store, key: &str) -> Task {
    tasks::get_task(s, &k(key), 0, None).await.unwrap().task
}

async fn patch(s: &Store, key: &str, p: TaskPatch) {
    update_task(s, &me(), &k(key), p).await.unwrap();
}

fn last_event(d: &tempfile::TempDir) -> i64 {
    raw(&db_path(d))
        .query_row("SELECT max(id) FROM events", [], |r| r.get(0))
        .unwrap()
}

fn dep(key: &str) -> DepSpec {
    DepSpec {
        task: k(key),
        dep_type: DepType::FinishToStart,
        lag_days: 0,
    }
}

#[tokio::test]
async fn undo_field_update() {
    let (d, s) = setup().await;
    let a = mk(&s, |n| n.priority = Some(2)).await;
    patch(
        &s,
        &a,
        TaskPatch {
            title: Some("renamed".into()),
            status: Some(Status::Done),
            priority: Some(0),
            due_date: Some(Some("2026-12-20".into())),
            ..TaskPatch::default()
        },
    )
    .await;
    undo(&s, &me(), last_event(&d)).await.unwrap();
    let t = get(&s, &a).await;
    assert_eq!(
        (t.title.as_str(), t.status, t.priority, t.due_date),
        ("t", Status::Todo, 2, None)
    );
    assert!(t.completed_at.is_none());
    assert_eq!(t.revision, 3);
}

#[tokio::test]
async fn undo_time_log() {
    let (d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    patch(
        &s,
        &a,
        TaskPatch {
            expected_revision: Some(1),
            add_actual_minutes: Some(30),
            ..TaskPatch::default()
        },
    )
    .await;
    undo(&s, &me(), last_event(&d)).await.unwrap();
    assert_eq!(get(&s, &a).await.actual_minutes, 0);
}

#[tokio::test]
async fn undo_labels_and_dependencies() {
    let (d, s) = setup().await;
    let p1 = mk(&s, |_| {}).await;
    let p2 = mk(&s, |_| {}).await;
    let a = mk(&s, |n| {
        n.labels = vec!["old".into()];
        n.depends_on = vec![dep(&p1)];
    })
    .await;
    patch(
        &s,
        &a,
        TaskPatch {
            labels_add: vec!["new".into()],
            labels_remove: vec!["old".into()],
            depends_on_add: vec![
                dep(&p2),
                DepSpec {
                    task: k(&p1),
                    dep_type: DepType::StartToStart,
                    lag_days: 1,
                },
            ],
            ..TaskPatch::default()
        },
    )
    .await;
    undo(&s, &me(), last_event(&d)).await.unwrap();
    assert_eq!(get(&s, &a).await.labels, vec!["old"]);
    let deps = tasks::get_task(&s, &k(&a), 0, None)
        .await
        .unwrap()
        .dependencies
        .depends_on;
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].task, p1);
    assert_eq!(deps[0].dep_type, DepType::FinishToStart);
    assert_eq!(deps[0].lag_days, 0);
}

/// A chain a → b → c → d with back-to-back dates.
async fn chain(s: &Store) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for i in 0..4 {
        let prev = keys.last().cloned();
        let key = mk(s, |n| {
            n.start_date = Some(format!("2026-12-{:02}", 1 + i * 2));
            n.due_date = Some(format!("2026-12-{:02}", 2 + i * 2));
            n.depends_on = prev.iter().map(|p| dep(p)).collect();
        })
        .await;
        keys.push(key);
    }
    keys
}

async fn dates(s: &Store, keys: &[String]) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for key in keys {
        let t = get(s, key).await;
        v.push((
            t.start_date.unwrap().to_string(),
            t.due_date.unwrap().to_string(),
        ));
    }
    v
}

#[tokio::test]
async fn undo_shift_transaction_all_tasks() {
    let (d, s) = setup().await;
    let keys = chain(&s).await;
    let before = dates(&s, &keys).await;
    patch(
        &s,
        &keys[0],
        TaskPatch {
            due_date: Some(Some("2026-12-10".into())),
            shift_dependents: true,
            ..TaskPatch::default()
        },
    )
    .await;
    assert_ne!(
        dates(&s, &keys).await,
        before,
        "the shift moved the dependents"
    );
    undo(&s, &me(), last_event(&d)).await.unwrap();
    assert_eq!(dates(&s, &keys).await, before);
}

#[tokio::test]
async fn undo_conflicts_when_any_task_changed_and_changes_nothing() {
    let (d, s) = setup().await;
    let keys = chain(&s).await;
    patch(
        &s,
        &keys[0],
        TaskPatch {
            due_date: Some(Some("2026-12-10".into())),
            shift_dependents: true,
            ..TaskPatch::default()
        },
    )
    .await;
    let shift_event = last_event(&d);
    let shifted = dates(&s, &keys).await;
    patch(
        &s,
        &keys[2],
        TaskPatch {
            title: Some("edited later".into()),
            ..TaskPatch::default()
        },
    )
    .await;
    let e = undo(&s, &me(), shift_event).await.unwrap_err();
    assert!(matches!(e, Error::Conflict { .. }), "{e:?}");
    assert_eq!(dates(&s, &keys).await, shifted);
}

#[tokio::test]
async fn undo_archive_cascade_restores_subtasks() {
    let (d, s) = setup().await;
    let parent = mk(&s, |_| {}).await;
    let child = mk(&s, |n| n.parent = Some(k(&parent))).await;
    let grandchild = mk(&s, |n| n.parent = Some(k(&child))).await;
    patch(
        &s,
        &parent,
        TaskPatch {
            archived: Some(true),
            ..TaskPatch::default()
        },
    )
    .await;
    undo(&s, &me(), last_event(&d)).await.unwrap();
    for key in [&parent, &child, &grandchild] {
        assert!(get(&s, key).await.archived_at.is_none(), "{key}");
    }
}

#[tokio::test]
async fn undo_create_archives_task() {
    let (d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    let changed = undo(&s, &me(), last_event(&d)).await.unwrap();
    assert!(get(&s, &a).await.archived_at.is_some());
    assert!(changed.iter().any(|t| t.key == a));
}

#[tokio::test]
async fn undo_writes_events_with_note() {
    let (d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    patch(
        &s,
        &a,
        TaskPatch {
            title: Some("x".into()),
            ..TaskPatch::default()
        },
    )
    .await;
    let id = last_event(&d);
    let agent = Ctx {
        user_id: 1,
        actor: Actor::Me,
    };
    undo(&s, &agent, id).await.unwrap();
    let (action, note, actor): (String, String, String) = raw(&db_path(&d))
        .query_row(
            "SELECT action, note, actor FROM events ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(action, "update");
    assert_eq!(note, format!("undo of event {id}"));
    assert_eq!(actor, "me");
}

#[tokio::test]
async fn undo_of_undo_reapplies() {
    let (d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    patch(
        &s,
        &a,
        TaskPatch {
            title: Some("second".into()),
            ..TaskPatch::default()
        },
    )
    .await;
    undo(&s, &me(), last_event(&d)).await.unwrap();
    assert_eq!(get(&s, &a).await.title, "t");
    undo(&s, &me(), last_event(&d)).await.unwrap();
    assert_eq!(get(&s, &a).await.title, "second");
}

#[tokio::test]
async fn undo_comment_event_rejected() {
    let (d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    tasks::add_comment(&s, &me(), &k(&a), "hi".into())
        .await
        .unwrap();
    let e = undo(&s, &me(), last_event(&d)).await.unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    let e = undo(&s, &me(), 9999).await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "{e:?}");
}

#[tokio::test]
async fn list_events_filters_by_actor_and_task() {
    let (_d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    let b = mk(&s, |_| {}).await;
    let agent = Ctx {
        user_id: 1,
        actor: Actor::Agent("bot".into()),
    };
    update_task(
        &s,
        &agent,
        &k(&b),
        TaskPatch {
            title: Some("by bot".into()),
            ..TaskPatch::default()
        },
    )
    .await
    .unwrap();
    let all = list_events(
        &s,
        EventQuery {
            limit: 50,
            ..EventQuery::default()
        },
    )
    .await
    .unwrap();
    assert!(all.len() >= 4);
    assert!(all.windows(2).all(|w| w[0].id > w[1].id), "newest first");
    let by_bot = list_events(
        &s,
        EventQuery {
            actor: Some("agent:bot".into()),
            limit: 50,
            ..EventQuery::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_bot.len(), 1);
    assert_eq!(by_bot[0].entity_key.as_deref(), Some(b.as_str()));
    assert_eq!(by_bot[0].diff.as_ref().unwrap()["title"]["new"], "by bot");
    let for_a = list_events(
        &s,
        EventQuery {
            task: Some(k(&a)),
            limit: 50,
            ..EventQuery::default()
        },
    )
    .await
    .unwrap();
    assert!(
        for_a
            .iter()
            .all(|e| e.entity_key.as_deref() == Some(a.as_str()))
    );
    let older = list_events(
        &s,
        EventQuery {
            before_id: Some(all[0].id),
            limit: 50,
            ..EventQuery::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(older.len(), all.len() - 1);
    assert!(
        list_events(
            &s,
            EventQuery {
                limit: 0,
                ..EventQuery::default()
            }
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn undo_create_refused_while_subtasks_live() {
    let (d, s) = setup().await;
    let p = mk(&s, |_| {}).await;
    let created = last_event(&d);
    let c = mk(&s, |n| n.parent = Some(k(&p))).await;
    let e = undo(&s, &me(), created).await.unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    assert!(get(&s, &p).await.archived_at.is_none());
    assert!(get(&s, &c).await.archived_at.is_none());
}

#[tokio::test]
async fn undo_unarchive_refused_while_later_subtasks_live() {
    let (d, s) = setup().await;
    let p = mk(&s, |_| {}).await;
    patch(
        &s,
        &p,
        TaskPatch {
            archived: Some(true),
            ..TaskPatch::default()
        },
    )
    .await;
    patch(
        &s,
        &p,
        TaskPatch {
            archived: Some(false),
            ..TaskPatch::default()
        },
    )
    .await;
    let unarchived = last_event(&d);
    let c = mk(&s, |n| n.parent = Some(k(&p))).await;
    let e = undo(&s, &me(), unarchived).await.unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    assert!(get(&s, &p).await.archived_at.is_none());
    assert!(get(&s, &c).await.archived_at.is_none());
}
