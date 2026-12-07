mod common;

use catnap::core::calendar::{add_days, today};
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::schedule::{Schedule, ScheduleQuery, get_schedule};
use catnap::core::store::Store;
use catnap::core::tasks::{NewTask, TaskPatch, create_task, update_task};
use catnap::core::types::{ProjectKey, Status};
use common::{db_path, key, me, new_task, project, raw, store};
use jiff::civil::Date;
use tempfile::TempDir;

async fn setup() -> (TempDir, Store, Date) {
    let (d, s) = store();
    raw(&db_path(&d))
        .execute("UPDATE users SET timezone = 'UTC'", [])
        .unwrap();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    (d, s, today("UTC").unwrap())
}

fn day(t: Date, n: i64) -> String {
    add_days(t, n).unwrap().to_string()
}

fn due(title: &str, d: String) -> NewTask {
    let mut t = new_task("CAT", title);
    t.due_date = Some(d);
    t
}

async fn mk(s: &Store, t: NewTask) -> String {
    create_task(s, &me(), t).await.unwrap().key
}

async fn sched(s: &Store, project: Option<&str>, horizon_days: u32) -> Schedule {
    let q = ScheduleQuery {
        project: project.map(|p| ProjectKey::parse(p).unwrap()),
        horizon_days,
    };
    get_schedule(s, &me(), q).await.unwrap()
}

fn keys(items: &[catnap::core::tasks::TaskListItem]) -> Vec<&str> {
    items.iter().map(|t| t.key.as_str()).collect()
}

async fn set(s: &Store, k: &str, p: TaskPatch) {
    update_task(s, &me(), &key(k), p).await.unwrap();
}

fn status(st: Status) -> TaskPatch {
    TaskPatch {
        status: Some(st),
        ..Default::default()
    }
}

fn fs(k: &str) -> DepSpec {
    DepSpec {
        task: key(k),
        dep_type: DepType::FinishToStart,
        lag_days: 0,
    }
}

fn dep_on(k: &str) -> TaskPatch {
    TaskPatch {
        depends_on_add: vec![fs(k)],
        ..Default::default()
    }
}

#[tokio::test]
async fn buckets_basic() {
    let (_d, s, t) = setup().await;
    mk(&s, due("late", day(t, -1))).await; // CAT-1
    mk(&s, due("soon", day(t, 3))).await; // CAT-2
    mk(&s, due("far", day(t, 15))).await; // CAT-3
    mk(&s, due("done late", day(t, -2))).await; // CAT-4
    set(&s, "CAT-4", status(Status::Done)).await;
    let mut b = due("idea", day(t, -1));
    b.status = Some(Status::Backlog);
    mk(&s, b).await; // CAT-5
    let r = sched(&s, None, 14).await;
    assert_eq!(keys(&r.overdue), ["CAT-1"]);
    assert_eq!(keys(&r.due_soon), ["CAT-2"]);
    let all: Vec<&str> = [&r.overdue, &r.due_soon, &r.blocked, &r.ready]
        .iter()
        .flat_map(|b| keys(b))
        .collect();
    assert!(!all.contains(&"CAT-5"), "backlog in a bucket: {all:?}");
    assert!(!all.contains(&"CAT-4"));
    assert_eq!(sched(&s, None, 16).await.due_soon.len(), 2);
}

#[tokio::test]
async fn blocked_and_ready() {
    let (_d, s, t) = setup().await;
    mk(&s, new_task("CAT", "manual")).await; // CAT-1
    set(&s, "CAT-1", status(Status::Blocked)).await;
    mk(&s, new_task("CAT", "pred")).await; // CAT-2
    mk(&s, new_task("CAT", "waits")).await; // CAT-3
    set(&s, "CAT-3", dep_on("CAT-2")).await;
    mk(&s, new_task("CAT", "doing waits")).await; // CAT-4
    set(&s, "CAT-4", dep_on("CAT-2")).await;
    set(&s, "CAT-4", status(Status::Doing)).await;
    let r = sched(&s, None, 14).await;
    assert_eq!(keys(&r.blocked), ["CAT-1", "CAT-3", "CAT-4"]);
    assert_eq!(keys(&r.ready), ["CAT-2"]);
    set(&s, "CAT-2", status(Status::Done)).await;
    let mut urgent = due("urgent", day(t, 5));
    urgent.priority = Some(0);
    mk(&s, urgent).await; // CAT-5
    mk(&s, due("p2 early", day(t, 1))).await; // CAT-6
    let r = sched(&s, None, 14).await;
    assert_eq!(keys(&r.ready), ["CAT-5", "CAT-6", "CAT-3"]);
}

#[tokio::test]
async fn violations_reported() {
    let (_d, s, t) = setup().await;
    let mut a = due("a", day(t, 2));
    a.start_date = Some(day(t, 1));
    mk(&s, a).await;
    let mut b = due("b", day(t, 3));
    b.start_date = Some(day(t, 2));
    mk(&s, b).await;
    set(&s, "CAT-2", dep_on("CAT-1")).await;
    let r = sched(&s, None, 14).await;
    assert_eq!(r.constraint_violations.len(), 1);
    let v = serde_json::to_value(&r.constraint_violations[0]).unwrap();
    assert_eq!(v["task"], "CAT-2");
    assert_eq!(v["depends_on"], "CAT-1");
    assert_eq!(v["type"], "finish_to_start");
    assert_eq!(v["field"], "start_date");
    assert_eq!(v["required"], day(t, 3));
    assert_eq!(v["actual"], day(t, 2));
    assert_eq!(r.counts.constraint_violations, 1);
}

#[tokio::test]
async fn critical_path_in_response() {
    let (_d, s, t) = setup().await;
    let mut a = due("a", day(t, 2));
    a.start_date = Some(day(t, 0));
    mk(&s, a).await; // 3 days
    mk(&s, new_task("CAT", "b")).await; // 1 day
    let mut c = new_task("CAT", "c");
    c.estimate_minutes = Some(960);
    mk(&s, c).await; // 2 days
    mk(&s, new_task("CAT", "lonely")).await;
    set(&s, "CAT-2", dep_on("CAT-1")).await;
    set(&s, "CAT-3", dep_on("CAT-2")).await;
    let r = sched(&s, None, 14).await;
    let v = serde_json::to_value(&r.critical_path).unwrap();
    assert_eq!(
        v,
        serde_json::json!([
            {"task":"CAT-1","title":"a","duration_days":3},
            {"task":"CAT-2","title":"b","duration_days":1},
            {"task":"CAT-3","title":"c","duration_days":2},
        ])
    );
}

#[tokio::test]
async fn project_scope_and_archived_project() {
    let (d, s, _t) = setup().await;
    mk(&s, new_task("CAT", "c")).await;
    mk(&s, new_task("DOG", "d")).await;
    assert_eq!(keys(&sched(&s, Some("DOG"), 14).await.ready), ["DOG-1"]);
    raw(&db_path(&d))
        .execute(
            "UPDATE projects SET status = 'archived' WHERE key = 'DOG'",
            [],
        )
        .unwrap();
    assert_eq!(keys(&sched(&s, None, 14).await.ready), ["CAT-1"]);
    let q = ScheduleQuery {
        project: Some(ProjectKey::parse("NOPE").unwrap()),
        horizon_days: 14,
    };
    assert_eq!(
        get_schedule(&s, &me(), q).await.unwrap_err().code(),
        "not_found"
    );
}

#[tokio::test]
async fn bucket_cap_and_counts() {
    let (_d, s, _t) = setup().await;
    for i in 0..55 {
        mk(&s, new_task("CAT", &format!("t{i}"))).await;
    }
    let r = sched(&s, None, 14).await;
    assert_eq!(r.ready.len(), 50);
    assert_eq!(r.counts.ready, 55);
}

#[tokio::test]
async fn horizon_bounds() {
    let (_d, s, _t) = setup().await;
    for h in [0, 91] {
        let q = ScheduleQuery {
            project: None,
            horizon_days: h,
        };
        assert_eq!(
            get_schedule(&s, &me(), q).await.unwrap_err().code(),
            "validation",
            "{h}"
        );
    }
}

#[tokio::test]
async fn today_and_timezone_echoed() {
    let (d, s, _t) = setup().await;
    raw(&db_path(&d))
        .execute("UPDATE users SET timezone = 'Asia/Tokyo'", [])
        .unwrap();
    let r = sched(&s, None, 14).await;
    assert_eq!(r.timezone, "Asia/Tokyo");
    assert_eq!(r.today, today("Asia/Tokyo").unwrap());
    assert_eq!(r.horizon_days, 14);
}

#[tokio::test]
async fn requirement_past_max_date_does_not_break_schedule() {
    let (_d, s, t) = setup().await;
    mk(&s, due("end of time", "9999-12-31".into())).await; // CAT-1
    let mut b = new_task("CAT", "after");
    b.start_date = Some("9999-12-01".into());
    b.due_date = Some("9999-12-31".into());
    b.depends_on = vec![fs("CAT-1")];
    mk(&s, b).await; // CAT-2
    mk(&s, due("normal", day(t, -1))).await; // CAT-3
    let v = sched(&s, Some("CAT"), 14).await;
    assert_eq!(keys(&v.overdue), ["CAT-3"]);
}
