mod common;

use catnap::core::store::Store;
use catnap::core::tasks::{self, NewTask, Task, TaskPatch, create_task, set_baseline, update_task};
use catnap::core::types::{ProjectKey, Status, TaskKey};
use catnap::core::undo::undo;
use common::{db_path, me, new_task, project, raw, store};

fn k(s: &str) -> TaskKey {
    TaskKey::parse(s).unwrap()
}

fn pk(s: &str) -> ProjectKey {
    ProjectKey::parse(s).unwrap()
}

async fn mk(s: &Store, proj: &str, f: impl FnOnce(&mut NewTask)) -> String {
    let mut n = new_task(proj, "t");
    f(&mut n);
    create_task(s, &me(), n).await.unwrap().key
}

async fn get(s: &Store, key: &str) -> Task {
    tasks::get_task(s, &k(key), 0, None).await.unwrap().task
}

fn d(s: &str) -> Option<jiff::civil::Date> {
    Some(s.parse().unwrap())
}

async fn setup() -> (tempfile::TempDir, Store) {
    let (dir, s) = store();
    project(&s, "CAT").await;
    (dir, s)
}

#[tokio::test]
async fn set_baseline_copies_open_task_dates() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", |n| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-05".into());
    })
    .await;
    let b = mk(&s, "CAT", |n| {
        n.status = Some(Status::Doing);
        n.due_date = Some("2026-12-10".into());
    })
    .await;
    let changed = set_baseline(&s, &me(), &pk("CAT"), false).await.unwrap();
    assert_eq!(changed.len(), 2);
    let ta = get(&s, &a).await;
    assert_eq!(ta.baseline_start, d("2026-12-01"));
    assert_eq!(ta.baseline_end, d("2026-12-05"));
    let tb = get(&s, &b).await;
    assert_eq!(tb.baseline_start, None);
    assert_eq!(tb.baseline_end, d("2026-12-10"));
}

#[tokio::test]
async fn set_baseline_skips_done_backlog_undated_archived_and_other_projects() {
    let (_d, s) = setup().await;
    project(&s, "DOG").await;
    let due = |n: &mut NewTask| n.due_date = Some("2026-12-10".into());
    let done = mk(&s, "CAT", |n| {
        due(n);
        n.status = Some(Status::Done);
    })
    .await;
    let backlog = mk(&s, "CAT", |n| {
        due(n);
        n.status = Some(Status::Backlog);
    })
    .await;
    let undated = mk(&s, "CAT", |_| {}).await;
    let archived = mk(&s, "CAT", due).await;
    update_task(
        &s,
        &me(),
        &k(&archived),
        TaskPatch {
            archived: Some(true),
            ..TaskPatch::default()
        },
    )
    .await
    .unwrap();
    let other = mk(&s, "DOG", due).await;
    let changed = set_baseline(&s, &me(), &pk("CAT"), false).await.unwrap();
    assert!(changed.is_empty(), "{changed:?}");
    for key in [done, backlog, undated, archived, other] {
        let t = get(&s, &key).await;
        assert_eq!((t.baseline_start, t.baseline_end), (None, None), "{key}");
    }
}

#[tokio::test]
async fn set_baseline_is_one_transaction_and_undo_reverts_it() {
    let (dir, s) = setup().await;
    let due = |n: &mut NewTask| n.due_date = Some("2026-12-10".into());
    let a = mk(&s, "CAT", due).await;
    let b = mk(&s, "CAT", due).await;
    set_baseline(&s, &me(), &pk("CAT"), false).await.unwrap();
    let conn = raw(&db_path(&dir));
    let (first, txs): (i64, i64) = conn
        .query_row(
            "SELECT min(id), count(DISTINCT tx_id) FROM events WHERE diff LIKE '%baseline_end%'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(txs, 1);
    undo(&s, &me(), first).await.unwrap();
    for key in [a, b] {
        assert_eq!(get(&s, &key).await.baseline_end, None, "{key}");
    }
}

#[tokio::test]
async fn clear_baseline_nulls_every_task() {
    let (dir, s) = setup().await;
    let a = mk(&s, "CAT", |n| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-05".into());
    })
    .await;
    set_baseline(&s, &me(), &pk("CAT"), false).await.unwrap();
    let cleared = set_baseline(&s, &me(), &pk("CAT"), true).await.unwrap();
    assert_eq!(cleared.len(), 1);
    let t = get(&s, &a).await;
    assert_eq!((t.baseline_start, t.baseline_end), (None, None));
    let count = |c: &rusqlite::Connection| -> i64 {
        c.query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap()
    };
    let before = count(&raw(&db_path(&dir)));
    assert!(
        set_baseline(&s, &me(), &pk("CAT"), true)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(count(&raw(&db_path(&dir))), before);
}

#[tokio::test]
async fn baseline_survives_date_change() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", |n| n.due_date = Some("2026-12-05".into())).await;
    set_baseline(&s, &me(), &pk("CAT"), false).await.unwrap();
    update_task(
        &s,
        &me(),
        &k(&a),
        TaskPatch {
            due_date: Some(Some("2026-12-20".into())),
            ..TaskPatch::default()
        },
    )
    .await
    .unwrap();
    let t = get(&s, &a).await;
    assert_eq!(t.baseline_end, d("2026-12-05"));
    assert_eq!(t.due_date, d("2026-12-20"));
}
