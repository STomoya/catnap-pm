mod common;

use catnap::core::Error;
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::store::Store;
use catnap::core::tasks::{self, NewTask, Reschedule, Task, create_task, reschedule};
use common::{key, me, new_task, project, store};

fn d(s: &str) -> Option<jiff::civil::Date> {
    Some(s.parse().unwrap())
}

async fn mk(s: &Store, f: impl FnOnce(&mut NewTask)) -> Task {
    let mut n = new_task("CAT", "t");
    f(&mut n);
    create_task(s, &me(), n).await.unwrap()
}

async fn get(s: &Store, k: &str) -> Task {
    tasks::get_task(s, &key(k), 0, None).await.unwrap().task
}

fn r(revision: i64, start: &str, end: &str, shift: bool) -> Reschedule {
    Reschedule {
        revision,
        start: start.into(),
        end: end.into(),
        shift,
    }
}

async fn setup() -> (tempfile::TempDir, Store) {
    let (dir, s) = store();
    project(&s, "CAT").await;
    (dir, s)
}

async fn chain(s: &Store) -> (Task, Task) {
    let a = mk(s, |n| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-02".into());
    })
    .await;
    let a_key = a.key.clone();
    let b = mk(s, |n| {
        n.start_date = Some("2026-12-03".into());
        n.due_date = Some("2026-12-04".into());
        n.depends_on = vec![DepSpec {
            task: key(&a_key),
            dep_type: DepType::FinishToStart,
            lag_days: 0,
        }];
    })
    .await;
    (a, b)
}

#[tokio::test]
async fn reschedule_moves_both_dates() {
    let (_d, s) = setup().await;
    let a = mk(&s, |n| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-02".into());
    })
    .await;
    let w = reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-05", "2026-12-08", false),
    )
    .await
    .unwrap();
    assert_eq!(w.task.start_date, d("2026-12-05"));
    assert_eq!(w.task.due_date, d("2026-12-08"));
}

#[tokio::test]
async fn reschedule_due_only_keeps_start_empty() {
    let (_d, s) = setup().await;
    let a = mk(&s, |n| n.due_date = Some("2026-12-02".into())).await;
    reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-03", "2026-12-04", false),
    )
    .await
    .unwrap();
    let t = get(&s, &a.key).await;
    assert_eq!(t.start_date, None);
    assert_eq!(t.due_date, d("2026-12-04"));
}

#[tokio::test]
async fn reschedule_start_only_keeps_due_empty() {
    let (_d, s) = setup().await;
    let a = mk(&s, |n| n.start_date = Some("2026-12-02".into())).await;
    reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-03", "2026-12-04", false),
    )
    .await
    .unwrap();
    let t = get(&s, &a.key).await;
    assert_eq!(t.start_date, d("2026-12-03"));
    assert_eq!(t.due_date, None);
}

#[tokio::test]
async fn reschedule_shift_pushes_dependent() {
    let (_d, s) = setup().await;
    let (a, b) = chain(&s).await;
    let w = reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-05", "2026-12-06", true),
    )
    .await
    .unwrap();
    assert!(w.changed.iter().any(|c| c.key == b.key), "{:?}", w.changed);
    let tb = get(&s, &b.key).await;
    assert_eq!(tb.start_date, d("2026-12-07"));
    assert_eq!(tb.due_date, d("2026-12-08"));
}

#[tokio::test]
async fn reschedule_without_shift_leaves_dependent() {
    let (_d, s) = setup().await;
    let (a, b) = chain(&s).await;
    reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-05", "2026-12-06", false),
    )
    .await
    .unwrap();
    assert_eq!(get(&s, &b.key).await.start_date, d("2026-12-03"));
}

#[tokio::test]
async fn reschedule_stale_revision_conflicts() {
    let (_d, s) = setup().await;
    let a = mk(&s, |n| n.due_date = Some("2026-12-02".into())).await;
    let e = reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision - 1, "2026-12-03", "2026-12-03", false),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::Conflict { .. }), "{e:?}");
    assert_eq!(get(&s, &a.key).await.due_date, d("2026-12-02"));
}

#[tokio::test]
async fn reschedule_undated_is_validation() {
    let (_d, s) = setup().await;
    let a = mk(&s, |_| {}).await;
    let e = reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-03", "2026-12-03", false),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn reschedule_start_after_end_is_validation() {
    let (_d, s) = setup().await;
    let a = mk(&s, |n| n.due_date = Some("2026-12-02".into())).await;
    let e = reschedule(
        &s,
        &me(),
        &key(&a.key),
        r(a.revision, "2026-12-05", "2026-12-03", false),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}
