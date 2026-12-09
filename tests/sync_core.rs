mod common;

use catnap::core::Error;
use catnap::core::links::Source;
use catnap::core::store::Store;
use catnap::core::sync::{
    self, Automation, IssueState, PrState, Retry, apply_issue, apply_pr, record_failure,
    record_success, repos_to_poll,
};
use catnap::core::tasks::{TaskPatch, create_task, get_task, update_task};
use catnap::core::types::{ProjectKey, Status};
use common::{db_path, key, me, new_task, project, raw, store};
use jiff::Timestamp;
use tempfile::TempDir;

const OFF: Automation = Automation {
    start_on_pr_open: false,
    complete_on_merge: false,
};

async fn setup() -> (TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    for t in ["one", "two"] {
        create_task(&s, &me(), new_task("CAT", t)).await.unwrap();
    }
    (d, s)
}

fn sql(d: &TempDir, q: &str) {
    raw(&db_path(d)).execute_batch(q).unwrap();
}

fn count(d: &TempDir, q: &str) -> i64 {
    raw(&db_path(d)).query_row(q, [], |r| r.get(0)).unwrap()
}

fn pr(number: u64, branch: &str, body: &str, state: &str) -> PrState {
    PrState {
        auto_link: true,
        repo: "o/r".into(),
        number,
        title: format!("PR {number}"),
        state: state.into(),
        url: format!("https://github.com/o/r/pull/{number}"),
        branch: branch.into(),
        body: body.into(),
        etag: Some(format!("\"p{number}\"")),
        commit_messages: None,
    }
}

async fn status(s: &Store, k: &str) -> Status {
    get_task(s, &key(k), 0, None).await.unwrap().task.status
}

async fn set_status(s: &Store, k: &str, st: Status) {
    let p = TaskPatch {
        status: Some(st),
        ..Default::default()
    };
    update_task(s, &me(), &key(k), p).await.unwrap();
}

#[tokio::test]
async fn repos_to_poll_unions_default_and_links() {
    let (d, s) = setup().await;
    project(&s, "DOG").await;
    project(&s, "OLD").await;
    create_task(&s, &me(), new_task("DOG", "d")).await.unwrap();
    sql(
        &d,
        "UPDATE projects SET default_repo = 'o/a' WHERE key = 'CAT';
         UPDATE projects SET default_repo = 'o/z', status = 'archived' WHERE key = 'OLD';
         INSERT INTO links (task_id, kind, repo, external_id) VALUES (3, 'pr', 'o/b', '1');
         INSERT INTO links (task_id, kind, repo, external_id, source, dismissed_at)
           VALUES (3, 'pr', 'o/gone', '1', 'branch', '2026-01-01T00:00:00.000Z');",
    );
    assert_eq!(repos_to_poll(&s, None).await.unwrap(), vec!["o/a", "o/b"]);
    let dog = ProjectKey::parse("DOG").unwrap();
    assert_eq!(repos_to_poll(&s, Some(&dog)).await.unwrap(), vec!["o/b"]);
}

#[tokio::test]
async fn cursor_round_trip_and_backoff() {
    let (_d, s) = setup().await;
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    let mut c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.failures, 0);
    for _ in 0..3 {
        c = record_failure(&s, "o/r", "GitHub answered 500", 0, now)
            .await
            .unwrap();
    }
    assert_eq!(c.failures, 3);
    assert_eq!(c.backoff_until.as_deref(), Some("2027-01-15T08:04:00.000Z"));
    assert_eq!(c.last_error.as_deref(), Some("GitHub answered 500"));
    let c = record_failure(&s, "o/r", "rate limited", 900, now)
        .await
        .unwrap();
    assert_eq!(c.backoff_until.as_deref(), Some("2027-01-15T08:15:00.000Z"));
    record_success(
        &s,
        "o/r",
        Some("\"e1\"".into()),
        Some("2026-12-01T00:00:00Z".into()),
        now,
    )
    .await
    .unwrap();
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!((c.failures, c.backoff_until, c.last_error), (0, None, None));
    assert_eq!(c.etag.as_deref(), Some("\"e1\""));
    assert_eq!(c.since.as_deref(), Some("2026-12-01T00:00:00Z"));
    assert_eq!(
        c.last_polled_at.as_deref(),
        Some("2027-01-15T08:00:00.000Z")
    );
    assert_eq!(sync::cursors(&s).await.unwrap().len(), 1);
}

#[tokio::test]
async fn branch_rule_links_with_source() {
    let (d, s) = setup().await;
    let a = apply_pr(&s, pr(5, "cat-1-x", "", "open"), OFF)
        .await
        .unwrap();
    assert_eq!(a.linked, vec![key("CAT-1")]);
    let links = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].source, Source::Branch);
    assert_eq!(links[0].title.as_deref(), Some("PR 5"));
    assert_eq!(links[0].state.as_deref(), Some("open"));
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'create' AND actor = 'github'"
        ),
        1
    );
}

#[tokio::test]
async fn multiple_tasks_per_pr() {
    let (_d, s) = setup().await;
    let a = apply_pr(&s, pr(5, "main", "Closes CAT-1, CAT-2", "open"), OFF)
        .await
        .unwrap();
    assert_eq!(a.linked, vec![key("CAT-1"), key("CAT-2")]);
    for k in ["CAT-1", "CAT-2"] {
        let l = get_task(&s, &key(k), 0, None).await.unwrap().links;
        assert_eq!(l[0].source, Source::PrBody);
    }
}

#[tokio::test]
async fn trailer_rule_uses_commit_messages() {
    let (_d, s) = setup().await;
    let mut p = pr(5, "main", "", "open");
    p.commit_messages = Some(vec!["x\n\nTask: CAT-2".into()]);
    let a = apply_pr(&s, p, OFF).await.unwrap();
    assert_eq!(a.linked, vec![key("CAT-2")]);
    assert_eq!(
        get_task(&s, &key("CAT-2"), 0, None).await.unwrap().links[0].source,
        Source::Trailer
    );
}

#[tokio::test]
async fn strict_keys_create_nothing() {
    let (d, s) = setup().await;
    project(&s, "OLD").await;
    create_task(&s, &me(), new_task("OLD", "o")).await.unwrap();
    sql(
        &d,
        "UPDATE projects SET status = 'archived' WHERE key = 'OLD'",
    );
    let a = apply_pr(
        &s,
        pr(
            5,
            "utf-8-fix",
            "Fixes UTF-8 and CAT-99, refs OLD-1, closes XCAT-1",
            "open",
        ),
        OFF,
    )
    .await
    .unwrap();
    assert!(a.linked.is_empty());
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 0);
    assert_eq!(
        count(&d, "SELECT count(*) FROM events WHERE entity_type = 'link'"),
        0
    );
}

#[tokio::test]
async fn manual_link_blocks_auto() {
    let (d, s) = setup().await;
    sql(
        &d,
        "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'pr', 'o/r', '5')",
    );
    let a = apply_pr(&s, pr(5, "main", "Fixes CAT-2", "open"), OFF)
        .await
        .unwrap();
    assert!(a.linked.is_empty());
    assert!(
        get_task(&s, &key("CAT-2"), 0, None)
            .await
            .unwrap()
            .links
            .is_empty()
    );
    let l = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().links;
    assert_eq!(l[0].source, Source::Manual);
    assert_eq!(l[0].title.as_deref(), Some("PR 5"));
}

#[tokio::test]
async fn dismissed_stays_dismissed() {
    let (d, s) = setup().await;
    sql(
        &d,
        "INSERT INTO links (task_id, kind, repo, external_id, source, dismissed_at)
         VALUES (1, 'pr', 'o/r', '5', 'branch', '2026-01-01T00:00:00.000Z')",
    );
    let a = apply_pr(&s, pr(5, "cat-1-x", "", "merged"), OFF)
        .await
        .unwrap();
    assert!(a.linked.is_empty());
    assert!(
        get_task(&s, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .links
            .is_empty()
    );
    assert_eq!(
        count(&d, "SELECT count(*) FROM events WHERE entity_type = 'link'"),
        0
    );
}

#[tokio::test]
async fn mirror_update_events_only_on_change() {
    let (d, s) = setup().await;
    apply_pr(&s, pr(5, "cat-1-x", "", "open"), OFF)
        .await
        .unwrap();
    apply_pr(&s, pr(5, "cat-1-x", "", "open"), OFF)
        .await
        .unwrap();
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'update'"
        ),
        0
    );
    apply_pr(&s, pr(5, "cat-1-x", "", "merged"), OFF)
        .await
        .unwrap();
    apply_pr(&s, pr(5, "cat-1-x", "", "merged"), OFF)
        .await
        .unwrap();
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'update'"
        ),
        1
    );
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 1);
}

#[tokio::test]
async fn automation_off_by_default() {
    let (_d, s) = setup().await;
    let a = apply_pr(&s, pr(5, "cat-1-x", "", "open"), OFF)
        .await
        .unwrap();
    assert!(a.status_changed.is_empty());
    assert_eq!(status(&s, "CAT-1").await, Status::Todo);
}

#[tokio::test]
async fn auto_start_on_pr_open() {
    let (d, s) = setup().await;
    set_status(&s, "CAT-2", Status::Done).await;
    let on = Automation {
        start_on_pr_open: true,
        complete_on_merge: false,
    };
    let a = apply_pr(&s, pr(5, "main", "Refs CAT-1, CAT-2", "open"), on)
        .await
        .unwrap();
    assert_eq!(a.status_changed, vec![key("CAT-1")]);
    assert_eq!(status(&s, "CAT-1").await, Status::Doing);
    assert_eq!(status(&s, "CAT-2").await, Status::Done);
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'task' AND actor = 'github' AND diff LIKE '%doing%'"
        ),
        1
    );
}

#[tokio::test]
async fn auto_complete_needs_all_links() {
    let (d, s) = setup().await;
    set_status(&s, "CAT-1", Status::Doing).await;
    sql(
        &d,
        "INSERT INTO links (task_id, kind, repo, external_id, external_state) VALUES (1, 'issue', 'o/r', '2', 'open')",
    );
    let on = Automation {
        start_on_pr_open: false,
        complete_on_merge: true,
    };
    apply_pr(&s, pr(1, "cat-1-x", "", "merged"), on)
        .await
        .unwrap();
    assert_eq!(status(&s, "CAT-1").await, Status::Doing);
    let issue = IssueState {
        repo: "o/r".into(),
        number: 2,
        title: "Bug".into(),
        state: "closed".into(),
        url: "https://github.com/o/r/issues/2".into(),
    };
    let a = apply_issue(&s, issue, on).await.unwrap();
    assert_eq!(a.status_changed, vec![key("CAT-1")]);
    assert_eq!(status(&s, "CAT-1").await, Status::Done);
}

#[tokio::test]
async fn closed_unmerged_pr_does_not_complete() {
    let (_d, s) = setup().await;
    set_status(&s, "CAT-1", Status::Doing).await;
    let on = Automation {
        start_on_pr_open: false,
        complete_on_merge: true,
    };
    apply_pr(&s, pr(1, "cat-1-x", "", "closed"), on)
        .await
        .unwrap();
    assert_eq!(status(&s, "CAT-1").await, Status::Doing);
}

#[tokio::test]
async fn abandoned_pr_does_not_block_a_merged_redo() {
    let (_d, s) = setup().await;
    set_status(&s, "CAT-1", Status::Doing).await;
    let on = Automation {
        start_on_pr_open: false,
        complete_on_merge: true,
    };
    apply_pr(&s, pr(10, "cat-1-first", "", "closed"), on)
        .await
        .unwrap();
    assert_eq!(status(&s, "CAT-1").await, Status::Doing);
    let a = apply_pr(&s, pr(11, "cat-1-redo", "", "merged"), on)
        .await
        .unwrap();
    assert_eq!(a.status_changed, vec![key("CAT-1")]);
    assert_eq!(status(&s, "CAT-1").await, Status::Done);
}

#[tokio::test]
async fn automation_retries_once_then_records_conflict() {
    let conflict = || Error::Conflict {
        message: "changed".into(),
        current_revision: 2,
        current: serde_json::Value::Null,
    };
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let r = sync::with_one_retry(|attempt| {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let c = conflict();
        async move { if attempt == 0 { Err(c) } else { Ok(7) } }
    })
    .await
    .unwrap();
    assert!(matches!(r, Retry::Done(7)));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    calls.store(0, std::sync::atomic::Ordering::SeqCst);
    let r: Retry<i32> = sync::with_one_retry(|_| {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let c = conflict();
        async move { Err(c) }
    })
    .await
    .unwrap();
    assert!(matches!(r, Retry::GaveUp));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let r: Result<Retry<i32>, Error> =
        sync::with_one_retry(|_| async { Err(Error::Validation("x".into())) }).await;
    assert!(matches!(r, Err(Error::Validation(_))));
}

#[tokio::test]
async fn conflict_event_recorded() {
    let (d, s) = setup().await;
    sync::record_sync_conflict(&s, &key("CAT-1"), "PR o/r#5")
        .await
        .unwrap();
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'task' AND action = 'sync_conflict' AND actor = 'github' AND note LIKE '%o/r#5%'"
        ),
        1
    );
}

#[tokio::test]
async fn worker_never_touches_fields() {
    let (_d, s) = setup().await;
    let before = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().task;
    let on = Automation {
        start_on_pr_open: true,
        complete_on_merge: true,
    };
    apply_pr(&s, pr(5, "cat-1-x", "body text", "open"), on)
        .await
        .unwrap();
    let after = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().task;
    assert_eq!(
        (
            &after.title,
            &after.body,
            after.priority,
            &after.start_date,
            &after.due_date
        ),
        (
            &before.title,
            &before.body,
            before.priority,
            &before.start_date,
            &before.due_date
        )
    );
}

#[tokio::test]
async fn refresh_link_fills_unsynced() {
    let (d, s) = setup().await;
    sql(
        &d,
        "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/r', '3')",
    );
    let un = sync::unsynced_links(&s, None, false).await.unwrap();
    assert_eq!(un.len(), 1);
    let f = catnap::core::links::Fetched {
        external_id: "3".into(),
        title: "Bug".into(),
        state: Some("open".into()),
        url: "u".into(),
        is_pr: false,
        etag: None,
    };
    sync::refresh_link(&s, un[0].id, f).await.unwrap();
    assert!(
        sync::unsynced_links(&s, None, false)
            .await
            .unwrap()
            .is_empty()
    );
    let l = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().links;
    assert_eq!(l[0].title.as_deref(), Some("Bug"));
    assert!(l[0].synced_at.is_some());
}

#[tokio::test]
async fn pr_etag_and_manual_lookup() {
    let (d, s) = setup().await;
    assert_eq!(sync::pr_etag(&s, "o/r", 5).await.unwrap(), None);
    apply_pr(&s, pr(5, "cat-1-x", "", "open"), OFF)
        .await
        .unwrap();
    assert_eq!(
        sync::pr_etag(&s, "o/r", 5).await.unwrap().as_deref(),
        Some("\"p5\"")
    );
    assert!(!sync::has_manual_link(&s, "o/r", 5).await.unwrap());
    sql(
        &d,
        "INSERT INTO links (task_id, kind, repo, external_id) VALUES (2, 'pr', 'o/r', '5')",
    );
    assert!(sync::has_manual_link(&s, "o/r", 5).await.unwrap());
}
