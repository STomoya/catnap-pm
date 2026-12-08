mod common;

use catnap::core::Error;
use catnap::core::deps::{DepSpec, DepType};
use catnap::core::store::Store;
use catnap::core::tasks::{
    self, NewTask, TaskFilter, TaskPatch, TaskQuery, TaskWrite, create_task, get_task, update_task,
};
use catnap::core::types::Status;
use common::{db_path, key, me, new_task, project, raw, store};
use serde_json::{Value, json};
use tempfile::TempDir;

async fn setup() -> (TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    project(&s, "DOG").await;
    (d, s)
}

async fn mk(s: &Store, t: NewTask) -> String {
    create_task(s, &me(), t).await.unwrap().key
}

async fn mkn(s: &Store, project: &str, n: usize) {
    for i in 0..n {
        mk(s, new_task(project, &format!("t{i}"))).await;
    }
}

fn fs(k: &str) -> DepSpec {
    spec(k, DepType::FinishToStart, 0)
}

fn spec(k: &str, dep_type: DepType, lag_days: i64) -> DepSpec {
    DepSpec {
        task: key(k),
        dep_type,
        lag_days,
    }
}

fn add(specs: Vec<DepSpec>) -> TaskPatch {
    TaskPatch {
        depends_on_add: specs,
        ..Default::default()
    }
}

async fn upd(s: &Store, k: &str, p: TaskPatch) -> Result<TaskWrite, Error> {
    update_task(s, &me(), &key(k), p).await
}

async fn rev(s: &Store, k: &str) -> i64 {
    get_task(s, &key(k), 0, None).await.unwrap().task.revision
}

fn last_diff(d: &TempDir) -> Value {
    let c = raw(&db_path(d));
    let diff: String = c
        .query_row(
            "SELECT diff FROM events WHERE entity_type = 'task' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&diff).unwrap()
}

fn edge_count(d: &TempDir) -> i64 {
    raw(&db_path(d))
        .query_row("SELECT count(*) FROM dependencies", [], |r| r.get(0))
        .unwrap()
}

fn code(r: Result<TaskWrite, Error>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().to_string(), e.to_string())
}

#[tokio::test]
async fn create_with_depends_on() {
    let (d, s) = setup().await;
    mkn(&s, "CAT", 1).await;
    let mut t = new_task("CAT", "b");
    t.depends_on = vec![fs("CAT-1")];
    mk(&s, t).await;
    assert_eq!(
        last_diff(&d)["dependencies"]["added"],
        json!([{"task":"CAT-1","type":"finish_to_start","lag_days":0}])
    );
    assert_eq!(edge_count(&d), 1);
}

#[tokio::test]
async fn add_and_remove_bump_revision_once() {
    let (d, s) = setup().await;
    mkn(&s, "CAT", 3).await;
    upd(&s, "CAT-3", add(vec![fs("CAT-1")])).await.unwrap();
    let before = rev(&s, "CAT-3").await;
    let p = TaskPatch {
        depends_on_add: vec![fs("CAT-2")],
        depends_on_remove: vec![key("CAT-1")],
        ..Default::default()
    };
    upd(&s, "CAT-3", p).await.unwrap();
    assert_eq!(rev(&s, "CAT-3").await, before + 1);
    let diff = last_diff(&d);
    assert_eq!(
        diff["dependencies"],
        json!({
            "added": [{"task":"CAT-2","type":"finish_to_start","lag_days":0}],
            "removed": [{"task":"CAT-1","type":"finish_to_start","lag_days":0}],
        })
    );
    assert_eq!(rev(&s, "CAT-1").await, 1, "predecessor revision unchanged");
}

#[tokio::test]
async fn readd_changes_type_or_noop() {
    let (d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    let r = rev(&s, "CAT-2").await;
    upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    assert_eq!(rev(&s, "CAT-2").await, r);
    upd(
        &s,
        "CAT-2",
        add(vec![spec("CAT-1", DepType::FinishToStart, 2)]),
    )
    .await
    .unwrap();
    assert_eq!(rev(&s, "CAT-2").await, r + 1);
    assert_eq!(
        last_diff(&d)["dependencies"],
        json!({
            "added": [{"task":"CAT-1","type":"finish_to_start","lag_days":2}],
            "removed": [{"task":"CAT-1","type":"finish_to_start","lag_days":0}],
        })
    );
    assert_eq!(edge_count(&d), 1);
}

#[tokio::test]
async fn remove_missing_is_noop() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    let p = TaskPatch {
        depends_on_remove: vec![key("CAT-1")],
        ..Default::default()
    };
    upd(&s, "CAT-2", p).await.unwrap();
    assert_eq!(rev(&s, "CAT-2").await, 1);
}

#[tokio::test]
async fn self_dependency_is_cycle() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 1).await;
    let (c, m) = code(upd(&s, "CAT-1", add(vec![fs("CAT-1")])).await);
    assert_eq!(c, "cycle");
    assert!(m.contains("CAT-1 -> CAT-1"), "{m}");
}

#[tokio::test]
async fn three_task_cycle_named() {
    let (d, s) = setup().await;
    mkn(&s, "CAT", 3).await;
    upd(&s, "CAT-1", add(vec![fs("CAT-2")])).await.unwrap();
    upd(&s, "CAT-2", add(vec![fs("CAT-3")])).await.unwrap();
    let (c, m) = code(upd(&s, "CAT-3", add(vec![fs("CAT-1")])).await);
    assert_eq!(c, "cycle");
    assert!(m.contains("CAT-3 -> CAT-1 -> CAT-2 -> CAT-3"), "{m}");
    assert_eq!(edge_count(&d), 2);
}

#[tokio::test]
async fn cross_project_cycle_named() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 1).await;
    mkn(&s, "DOG", 1).await;
    upd(&s, "CAT-1", add(vec![fs("DOG-1")])).await.unwrap();
    let (c, m) = code(upd(&s, "DOG-1", add(vec![fs("CAT-1")])).await);
    assert_eq!(c, "cycle");
    assert!(m.contains("DOG-1 -> CAT-1 -> DOG-1"), "{m}");
}

#[tokio::test]
async fn cycle_through_earlier_add_in_same_call() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 3).await;
    upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    let (c, _) = code(upd(&s, "CAT-1", add(vec![fs("CAT-3"), fs("CAT-2")])).await);
    assert_eq!(c, "cycle");
}

#[tokio::test]
async fn parent_and_descendants_rejected() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 1).await; // CAT-1
    let mut child = new_task("CAT", "child");
    child.parent = Some(key("CAT-1"));
    mk(&s, child).await; // CAT-2
    let mut grandchild = new_task("CAT", "grandchild");
    grandchild.parent = Some(key("CAT-2"));
    mk(&s, grandchild).await; // CAT-3
    for (task, dep) in [
        ("CAT-1", "CAT-2"),
        ("CAT-2", "CAT-1"),
        ("CAT-1", "CAT-3"),
        ("CAT-3", "CAT-1"),
    ] {
        let (c, _) = code(upd(&s, task, add(vec![fs(dep)])).await);
        assert_eq!(c, "validation", "{task} -> {dep}");
    }
    let mut t = new_task("CAT", "sub");
    t.parent = Some(key("CAT-1"));
    t.depends_on = vec![fs("CAT-1")];
    assert_eq!(
        create_task(&s, &me(), t).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn archived_predecessor_rejected() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    let p = TaskPatch {
        archived: Some(true),
        ..Default::default()
    };
    upd(&s, "CAT-1", p).await.unwrap();
    let (c, _) = code(upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await);
    assert_eq!(c, "validation");
}

#[tokio::test]
async fn missing_predecessor_not_found() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 1).await;
    let (c, _) = code(upd(&s, "CAT-1", add(vec![fs("CAT-9")])).await);
    assert_eq!(c, "not_found");
}

#[tokio::test]
async fn duplicate_and_overlap_rejected() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    let (c, _) = code(upd(&s, "CAT-2", add(vec![fs("CAT-1"), fs("CAT-1")])).await);
    assert_eq!(c, "validation");
    let p = TaskPatch {
        depends_on_add: vec![fs("CAT-1")],
        depends_on_remove: vec![key("CAT-1")],
        ..Default::default()
    };
    assert_eq!(code(upd(&s, "CAT-2", p).await).0, "validation");
    let mut t = new_task("CAT", "x");
    t.depends_on = vec![fs("CAT-1"), fs("CAT-1")];
    assert_eq!(
        create_task(&s, &me(), t).await.unwrap_err().code(),
        "validation"
    );
}

#[tokio::test]
async fn lag_out_of_range_rejected() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    for lag in [3651, -3651] {
        let (c, _) = code(
            upd(
                &s,
                "CAT-2",
                add(vec![spec("CAT-1", DepType::StartToStart, lag)]),
            )
            .await,
        );
        assert_eq!(c, "validation", "{lag}");
    }
    upd(
        &s,
        "CAT-2",
        add(vec![spec("CAT-1", DepType::StartToStart, -3650)]),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn stale_revision_writes_no_edge() {
    let (d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    let p = TaskPatch {
        expected_revision: Some(7),
        depends_on_add: vec![fs("CAT-1")],
        ..Default::default()
    };
    assert_eq!(code(upd(&s, "CAT-2", p).await).0, "conflict");
    assert_eq!(edge_count(&d), 0);
}

#[tokio::test]
async fn readiness_follows_new_edges() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    let ready = |s: Store| async move {
        let q = TaskQuery {
            filter: TaskFilter {
                ready: Some(true),
                ..Default::default()
            },
            sort: Default::default(),
            limit: 50,
            cursor: None,
        };
        tasks::list_tasks(&s, &me(), q)
            .await
            .unwrap()
            .tasks
            .into_iter()
            .map(|t| t.key)
            .collect::<Vec<_>>()
    };
    assert_eq!(ready(s.clone()).await.len(), 2);
    upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    assert_eq!(ready(s.clone()).await, ["CAT-1"]);
    let done = TaskPatch {
        status: Some(Status::Done),
        ..Default::default()
    };
    upd(&s, "CAT-1", done).await.unwrap();
    assert_eq!(ready(s.clone()).await, ["CAT-2"]);
}

#[tokio::test]
async fn get_task_lists_both_directions() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 3).await;
    upd(
        &s,
        "CAT-2",
        add(vec![spec("CAT-1", DepType::StartToStart, 2)]),
    )
    .await
    .unwrap();
    upd(&s, "CAT-3", add(vec![fs("CAT-2")])).await.unwrap();
    let t = get_task(&s, &key("CAT-2"), 0, None).await.unwrap();
    let v = serde_json::to_value(&t).unwrap();
    assert_eq!(
        v["dependencies"]["depends_on"],
        json!([{"task":"CAT-1","title":"t0","status":"todo","type":"start_to_start","lag_days":2}])
    );
    assert_eq!(v["dependencies"]["dependents"][0]["task"], "CAT-3");
    assert_eq!(
        v["dependencies"]["dependents"][0]["type"],
        "finish_to_start"
    );
}

fn dated(project: &str, title: &str, start: &str, due: &str) -> NewTask {
    let mut t = new_task(project, title);
    t.start_date = Some(start.into());
    t.due_date = Some(due.into());
    t
}

fn move_due(due: &str, shift: bool) -> TaskPatch {
    TaskPatch {
        due_date: Some(Some(due.into())),
        shift_dependents: shift,
        note: Some("slipped".into()),
        ..Default::default()
    }
}

async fn dates(s: &Store, k: &str) -> (String, String) {
    let t = get_task(s, &key(k), 0, None).await.unwrap().task;
    (
        t.start_date.map(|d| d.to_string()).unwrap_or_default(),
        t.due_date.map(|d| d.to_string()).unwrap_or_default(),
    )
}

fn events_of(d: &TempDir, action: &str) -> Vec<(i64, Value, Option<String>, i64)> {
    let c = raw(&db_path(d));
    let mut st = c
        .prepare("SELECT entity_id, diff, note, tx_id FROM events WHERE entity_type = 'task' AND action = ?1 ORDER BY id")
        .unwrap();
    st.query_map([action], |r| {
        let diff: String = r.get(1)?;
        Ok((
            r.get(0)?,
            serde_json::from_str(&diff).unwrap(),
            r.get(2)?,
            r.get(3)?,
        ))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

async fn chain(s: &Store) {
    mk(s, dated("CAT", "a", "2026-12-01", "2026-12-05")).await;
    mk(s, dated("CAT", "b", "2026-12-06", "2026-12-07")).await;
    mk(s, dated("CAT", "c", "2026-12-08", "2026-12-08")).await;
    upd(s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    upd(s, "CAT-3", add(vec![fs("CAT-2")])).await.unwrap();
}

#[tokio::test]
async fn shift_moves_chain_with_events() {
    let (d, s) = setup().await;
    chain(&s).await;
    let (r2, r3) = (rev(&s, "CAT-2").await, rev(&s, "CAT-3").await);
    let w = upd(&s, "CAT-1", move_due("2026-12-08", true))
        .await
        .unwrap();
    let keys: Vec<_> = w.changed.iter().map(|b| b.key.as_str()).collect();
    assert_eq!(keys, ["CAT-2", "CAT-3"]);
    assert_eq!(
        dates(&s, "CAT-2").await,
        ("2026-12-09".into(), "2026-12-10".into())
    );
    assert_eq!(
        dates(&s, "CAT-3").await,
        ("2026-12-11".into(), "2026-12-11".into())
    );
    assert_eq!(rev(&s, "CAT-2").await, r2 + 1);
    assert_eq!(rev(&s, "CAT-3").await, r3 + 1);
    let shifts = events_of(&d, "shift");
    assert_eq!(shifts.len(), 2);
    let root_tx = events_of(&d, "update").last().unwrap().3;
    for (_, diff, note, tx) in &shifts {
        assert_eq!(*tx, root_tx);
        assert_eq!(note.as_deref(), Some("slipped"));
        assert!(
            diff.get("start_date").is_some() && diff.get("revision").is_some(),
            "{diff}"
        );
    }
}

#[tokio::test]
async fn no_shift_without_flag() {
    let (_d, s) = setup().await;
    chain(&s).await;
    let w = upd(&s, "CAT-1", move_due("2026-12-08", false))
        .await
        .unwrap();
    assert!(w.changed.is_empty());
    assert_eq!(
        dates(&s, "CAT-2").await,
        ("2026-12-06".into(), "2026-12-07".into())
    );
}

#[tokio::test]
async fn earlier_or_new_dates_do_not_shift() {
    let (_d, s) = setup().await;
    chain(&s).await;
    let w = upd(&s, "CAT-1", move_due("2026-12-04", true))
        .await
        .unwrap();
    assert!(w.changed.is_empty());
    mk(&s, new_task("CAT", "undated")).await; // CAT-4
    mk(&s, dated("CAT", "after", "2026-12-02", "2026-12-02")).await; // CAT-5
    upd(&s, "CAT-5", add(vec![fs("CAT-4")])).await.unwrap();
    let w = upd(&s, "CAT-4", move_due("2026-12-20", true))
        .await
        .unwrap();
    assert!(w.changed.is_empty());
}

#[tokio::test]
async fn diamond_moves_each_task_once() {
    let (d, s) = setup().await;
    mk(&s, dated("CAT", "a", "2026-12-01", "2026-12-01")).await;
    mk(&s, dated("CAT", "b", "2026-12-02", "2026-12-02")).await;
    mk(&s, dated("CAT", "c", "2026-12-02", "2026-12-04")).await;
    mk(&s, dated("CAT", "d", "2026-12-05", "2026-12-05")).await;
    upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    upd(&s, "CAT-3", add(vec![fs("CAT-1")])).await.unwrap();
    upd(&s, "CAT-4", add(vec![fs("CAT-2"), fs("CAT-3")]))
        .await
        .unwrap();
    let w = upd(&s, "CAT-1", move_due("2026-12-03", true))
        .await
        .unwrap();
    assert_eq!(w.changed.len(), 3);
    // c moves to 12-04..12-06, so d must start 12-07.
    assert_eq!(
        dates(&s, "CAT-4").await,
        ("2026-12-07".into(), "2026-12-07".into())
    );
    assert_eq!(
        events_of(&d, "shift").iter().filter(|e| e.0 == 4).count(),
        1
    );
}

#[tokio::test]
async fn cross_project_dependent_shifts() {
    let (_d, s) = setup().await;
    mk(&s, dated("CAT", "a", "2026-12-01", "2026-12-01")).await;
    mk(&s, dated("DOG", "b", "2026-12-02", "2026-12-02")).await;
    upd(&s, "DOG-1", add(vec![fs("CAT-1")])).await.unwrap();
    let w = upd(&s, "CAT-1", move_due("2026-12-05", true))
        .await
        .unwrap();
    assert_eq!(w.changed[0].key, "DOG-1");
    assert_eq!(
        dates(&s, "DOG-1").await,
        ("2026-12-06".into(), "2026-12-06".into())
    );
}

#[tokio::test]
async fn shift_out_of_range_rolls_back() {
    let (_d, s) = setup().await;
    mk(&s, dated("CAT", "a", "2026-12-01", "2026-12-01")).await;
    mk(&s, dated("CAT", "b", "2026-12-02", "2026-12-02")).await;
    upd(
        &s,
        "CAT-2",
        add(vec![spec("CAT-1", DepType::FinishToStart, 3650)]),
    )
    .await
    .unwrap();
    let r1 = rev(&s, "CAT-1").await;
    let p = TaskPatch {
        start_date: Some(Some("9999-12-01".into())),
        due_date: Some(Some("9999-12-01".into())),
        shift_dependents: true,
        ..Default::default()
    };
    assert_eq!(code(upd(&s, "CAT-1", p).await).0, "validation");
    assert_eq!(rev(&s, "CAT-1").await, r1);
    assert_eq!(
        dates(&s, "CAT-1").await,
        ("2026-12-01".into(), "2026-12-01".into())
    );
}

fn reparent(k: &str) -> TaskPatch {
    TaskPatch {
        parent: Some(Some(key(k))),
        ..Default::default()
    }
}

#[tokio::test]
async fn reparent_under_predecessor_rejected() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    upd(&s, "CAT-2", add(vec![fs("CAT-1")])).await.unwrap();
    assert_eq!(
        code(upd(&s, "CAT-2", reparent("CAT-1")).await).0,
        "validation"
    );
    assert_eq!(
        code(upd(&s, "CAT-1", reparent("CAT-2")).await).0,
        "validation"
    );
}

#[tokio::test]
async fn reparent_with_edge_in_same_call_rejected() {
    let (d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    let p = TaskPatch {
        parent: Some(Some(key("CAT-1"))),
        depends_on_add: vec![fs("CAT-1")],
        ..Default::default()
    };
    assert_eq!(code(upd(&s, "CAT-2", p).await).0, "validation");
    assert_eq!(edge_count(&d), 0);
}

#[tokio::test]
async fn reparent_checks_whole_subtree_and_ancestors() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 4).await;
    upd(&s, "CAT-2", reparent("CAT-1")).await.unwrap(); // CAT-2 under CAT-1
    upd(&s, "CAT-4", reparent("CAT-3")).await.unwrap(); // CAT-4 under CAT-3
    upd(&s, "CAT-4", add(vec![fs("CAT-1")])).await.unwrap();
    // Moving CAT-3 under CAT-2 would make CAT-4 a descendant of CAT-1, which it depends on.
    assert_eq!(
        code(upd(&s, "CAT-3", reparent("CAT-2")).await).0,
        "validation"
    );
}

#[tokio::test]
async fn moving_away_from_old_parent_allows_edge_to_it() {
    let (_d, s) = setup().await;
    mkn(&s, "CAT", 2).await;
    upd(&s, "CAT-2", reparent("CAT-1")).await.unwrap();
    let p = TaskPatch {
        parent: Some(None),
        depends_on_add: vec![fs("CAT-1")],
        ..Default::default()
    };
    upd(&s, "CAT-2", p).await.unwrap();
}

#[tokio::test]
async fn unarchive_and_shift_lists_each_task_once() {
    let (_d, s) = setup().await;
    mk(&s, dated("CAT", "parent", "2026-12-01", "2026-12-02")).await; // CAT-1
    let mut sub = dated("CAT", "sub", "2026-12-05", "2026-12-05");
    sub.parent = Some(key("CAT-1"));
    mk(&s, sub).await; // CAT-2
    let mut mid = dated("CAT", "mid", "2026-12-03", "2026-12-04");
    mid.depends_on = vec![fs("CAT-1")];
    mk(&s, mid).await; // CAT-3
    upd(&s, "CAT-2", add(vec![fs("CAT-3")])).await.unwrap();
    upd(
        &s,
        "CAT-1",
        TaskPatch {
            archived: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut p = move_due("2026-12-10", true);
    p.archived = Some(false);
    let w = upd(&s, "CAT-1", p).await.unwrap();
    let mut seen: Vec<&str> = w.changed.iter().map(|c| c.key.as_str()).collect();
    seen.sort();
    assert_eq!(seen, ["CAT-2", "CAT-3"]);
    let c2 = w.changed.iter().find(|c| c.key == "CAT-2").unwrap();
    assert_eq!(c2.revision, rev(&s, "CAT-2").await);
}
