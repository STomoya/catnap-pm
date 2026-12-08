mod common;

use catnap::core::Error;
use catnap::core::store::Store;
use catnap::core::tasks::{self, Reorder, Task, TaskPatch, create_task, reorder_task};
use catnap::core::types::{Status, TaskKey};
use common::{db_path, me, new_task, project, raw, store};

async fn setup() -> (tempfile::TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    (d, s)
}

async fn mk(s: &Store, p: &str, title: &str) -> String {
    create_task(s, &me(), new_task(p, title)).await.unwrap().key
}

fn k(s: &str) -> TaskKey {
    TaskKey::parse(s).unwrap()
}

async fn get(s: &Store, key: &str) -> Task {
    tasks::get_task(s, &k(key), 0, None).await.unwrap().task
}

async fn column(s: &Store, keys: &[String]) -> Vec<String> {
    let mut v = Vec::new();
    for key in keys {
        let t = get(s, key).await;
        v.push((t.sort_order, t.key));
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().map(|(_, k)| k).collect()
}

fn mv(rev: i64, status: Option<Status>, after: Option<&str>, before: Option<&str>) -> Reorder {
    Reorder {
        status,
        after: after.map(k),
        before: before.map(k),
        expected_revision: Some(rev),
    }
}

#[tokio::test]
async fn move_between_neighbours() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let b = mk(&s, "CAT", "b").await;
    let c = mk(&s, "CAT", "c").await;
    reorder_task(&s, &me(), &k(&c), mv(1, None, Some(&a), Some(&b)))
        .await
        .unwrap();
    assert_eq!(
        column(&s, &[a.clone(), b.clone(), c.clone()]).await,
        vec![a.clone(), c.clone(), b.clone()]
    );
    reorder_task(&s, &me(), &k(&a), mv(1, None, Some(&b), None))
        .await
        .unwrap();
    assert_eq!(
        column(&s, &[a.clone(), b.clone(), c.clone()]).await,
        vec![c.clone(), b, a]
    );
}

#[tokio::test]
async fn move_to_other_column_sets_status() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let w = reorder_task(&s, &me(), &k(&a), mv(1, Some(Status::Done), None, None))
        .await
        .unwrap();
    assert_eq!(w.task.status, Status::Done);
    assert_eq!(w.task.sort_order, 1.0);
    assert!(w.task.completed_at.is_some());
}

#[tokio::test]
async fn reorder_bumps_revision_and_writes_event() {
    let (d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let b = mk(&s, "CAT", "b").await;
    let w = reorder_task(&s, &me(), &k(&b), mv(1, None, None, Some(&a)))
        .await
        .unwrap();
    assert_eq!(w.task.revision, 2);
    let diff: String = raw(&db_path(&d))
        .query_row(
            "SELECT diff FROM events WHERE entity_type = 'task' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(diff.contains("sort_order"), "{diff}");
}

#[tokio::test]
async fn renumber_after_repeated_inserts_keeps_order() {
    let (d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let b = mk(&s, "CAT", "b").await;
    let mut keys = vec![a.clone(), b.clone()];
    let mut expected = vec![a.clone()];
    let mut inserted = Vec::new();
    // Always drop right after `a`, halving the gap each time until it must renumber.
    for i in 0..60 {
        let n = mk(&s, "CAT", &format!("n{i}")).await;
        let rev = get(&s, &n).await.revision;
        reorder_task(
            &s,
            &me(),
            &k(&n),
            mv(rev, None, Some(&a), Some(expected.get(1).unwrap_or(&b))),
        )
        .await
        .unwrap();
        expected.insert(1, n.clone());
        inserted.push(n.clone());
        keys.push(n);
    }
    expected.push(b.clone());
    assert_eq!(column(&s, &keys).await, expected);
    let reorders: i64 = raw(&db_path(&d))
        .query_row(
            "SELECT count(*) FROM events WHERE action = 'reorder'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(reorders > 0, "renumbering writes reorder events");
}

#[tokio::test]
async fn stale_reorder_conflicts() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let p = TaskPatch {
        title: Some("x".into()),
        ..TaskPatch::default()
    };
    tasks::update_task(&s, &me(), &k(&a), p).await.unwrap();
    let e = reorder_task(&s, &me(), &k(&a), mv(1, Some(Status::Doing), None, None))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Conflict { .. }), "{e:?}");
    assert_eq!(get(&s, &a).await.status, Status::Todo);
}

#[tokio::test]
async fn neighbour_in_other_project_rejected() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let dog = mk(&s, "DOG", "d").await;
    let e = reorder_task(&s, &me(), &k(&a), mv(1, None, Some(&dog), None))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    let e = reorder_task(&s, &me(), &k(&a), mv(1, None, Some(&a), None))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn stale_neighbour_from_other_column_is_ignored() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", "a").await;
    let b = mk(&s, "CAT", "b").await;
    let c = mk(&s, "CAT", "c").await;
    reorder_task(&s, &me(), &k(&a), mv(1, None, Some(&c), None))
        .await
        .unwrap();
    let p = TaskPatch {
        status: Some(Status::Done),
        ..TaskPatch::default()
    };
    tasks::update_task(&s, &me(), &k(&a), p).await.unwrap();
    let status = get(&s, &b).await.status;
    reorder_task(&s, &me(), &k(&c), mv(1, Some(status), Some(&a), Some(&b)))
        .await
        .unwrap();
    assert_eq!(column(&s, &[b.clone(), c.clone()]).await, vec![c, b]);
}
