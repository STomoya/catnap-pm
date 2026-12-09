mod common;

use catnap::core::Error;
use catnap::core::calendar;
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::gantt::{Gantt, GanttTask, gantt};
use catnap::core::store::Store;
use catnap::core::tasks::{NewTask, TaskPatch, create_task, set_baseline, update_task};
use catnap::core::types::{ProjectKey, Status};
use common::{key, me, new_task, project, store};

fn pk(s: &str) -> ProjectKey {
    ProjectKey::parse(s).unwrap()
}

fn d(s: &str) -> jiff::civil::Date {
    s.parse().unwrap()
}

async fn mk(s: &Store, proj: &str, f: impl FnOnce(&mut NewTask)) -> String {
    let mut n = new_task(proj, "t");
    f(&mut n);
    create_task(s, &me(), n).await.unwrap().key
}

fn fs(k: &str) -> DepSpec {
    DepSpec {
        task: key(k),
        dep_type: DepType::FinishToStart,
        lag_days: 0,
    }
}

fn find<'a>(g: &'a Gantt, k: &str) -> Option<&'a GanttTask> {
    g.tasks.iter().find(|t| t.key == k)
}

async fn setup() -> (tempfile::TempDir, Store) {
    let (dir, s) = store();
    project(&s, "CAT").await;
    (dir, s)
}

#[tokio::test]
async fn gantt_includes_dated_visible_tasks_only() {
    let (_d, s) = setup().await;
    let dated = |n: &mut NewTask| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-03".into());
    };
    let todo = mk(&s, "CAT", dated).await;
    let done = mk(&s, "CAT", |n| {
        dated(n);
        n.status = Some(Status::Done);
    })
    .await;
    let due_only = mk(&s, "CAT", |n| n.due_date = Some("2026-12-10".into())).await;
    let start_only = mk(&s, "CAT", |n| n.start_date = Some("2026-12-04".into())).await;
    let backlog = mk(&s, "CAT", |n| {
        dated(n);
        n.status = Some(Status::Backlog);
    })
    .await;
    let cancelled = mk(&s, "CAT", |n| {
        dated(n);
        n.status = Some(Status::Cancelled);
    })
    .await;
    let archived = mk(&s, "CAT", dated).await;
    update_task(
        &s,
        &me(),
        &key(&archived),
        TaskPatch {
            archived: Some(true),
            ..TaskPatch::default()
        },
    )
    .await
    .unwrap();
    mk(&s, "CAT", |_| {}).await;
    let g = gantt(&s, &me(), &pk("CAT")).await.unwrap();
    for k in [&todo, &done, &due_only, &start_only] {
        assert!(find(&g, k).is_some(), "{k} missing");
    }
    for k in [&backlog, &cancelled, &archived] {
        assert!(find(&g, k).is_none(), "{k} shown");
    }
    assert_eq!(g.undated, 1);
    let t = find(&g, &due_only).unwrap();
    assert_eq!((t.start, t.end), (d("2026-12-10"), d("2026-12-10")));
    assert!(!t.has_start && t.has_due);
    let t = find(&g, &start_only).unwrap();
    assert_eq!((t.start, t.end), (d("2026-12-04"), d("2026-12-04")));
    assert!(t.has_start && !t.has_due);
    assert_eq!(find(&g, &done).unwrap().progress, 100);
    assert_eq!(find(&g, &todo).unwrap().progress, 0);
    assert_eq!(g.tasks.first().unwrap().start, d("2026-12-01"));
}

#[tokio::test]
async fn gantt_dependencies_and_violations() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", |n| n.due_date = Some("2026-12-10".into())).await;
    let b = mk(&s, "CAT", |n| n.start_date = Some("2026-12-05".into())).await;
    update_task(
        &s,
        &me(),
        &key(&b),
        TaskPatch {
            depends_on_add: vec![fs(&a)],
            ..TaskPatch::default()
        },
    )
    .await
    .unwrap();
    let g = gantt(&s, &me(), &pk("CAT")).await.unwrap();
    let tb = find(&g, &b).unwrap();
    assert_eq!(tb.dependencies, vec![a.clone()]);
    assert!(tb.violated);
    assert!(!find(&g, &a).unwrap().violated);
    assert_eq!(g.violations.len(), 1);
    assert_eq!(g.violations[0].task, b);
}

#[tokio::test]
async fn gantt_drops_arrows_to_tasks_outside_the_chart() {
    let (_d, s) = setup().await;
    project(&s, "DOG").await;
    let undated = mk(&s, "CAT", |_| {}).await;
    let other = mk(&s, "DOG", |n| n.due_date = Some("2026-12-01".into())).await;
    let b = mk(&s, "CAT", |n| {
        n.start_date = Some("2026-12-20".into());
        n.depends_on = vec![fs(&undated), fs(&other)];
    })
    .await;
    let g = gantt(&s, &me(), &pk("CAT")).await.unwrap();
    assert!(find(&g, &b).unwrap().dependencies.is_empty());
}

#[tokio::test]
async fn gantt_reports_today_and_baseline() {
    let (_d, s) = setup().await;
    let a = mk(&s, "CAT", |n| {
        n.start_date = Some("2026-12-01".into());
        n.due_date = Some("2026-12-05".into());
    })
    .await;
    set_baseline(&s, &me(), &pk("CAT"), false).await.unwrap();
    let g = gantt(&s, &me(), &pk("CAT")).await.unwrap();
    let t = find(&g, &a).unwrap();
    assert_eq!(t.baseline_start, Some(d("2026-12-01")));
    assert_eq!(t.baseline_end, Some(d("2026-12-05")));
    assert_eq!(g.today, calendar::today(&g.timezone).unwrap());
}

#[tokio::test]
async fn gantt_unknown_project_is_not_found() {
    let (_d, s) = setup().await;
    let e = gantt(&s, &me(), &pk("NOPE")).await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "{e:?}");
}
