mod common;

use catnap::config::Github;
use catnap::core::store::Store;
use catnap::core::sync;
use catnap::core::tasks::{create_task, get_task};
use catnap::core::types::{ProjectKey, Status};
use catnap::github::{Client, SyncNowError, Syncer};
use common::gh_mock::GhMock;
use common::{db_path, key, me, new_task, project, raw, store};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tempfile::TempDir;

const LIST: &str = "/repos/o/r/issues?";

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn later(secs: i64) -> Timestamp {
    now().checked_add(SignedDuration::from_secs(secs)).unwrap()
}

async fn setup(m: &GhMock, cfg: Github) -> (TempDir, Store, Syncer) {
    let (d, s) = store();
    project(&s, "CAT").await;
    for t in ["one", "two"] {
        create_task(&s, &me(), new_task("CAT", t)).await.unwrap();
    }
    raw(&db_path(&d))
        .execute("UPDATE projects SET default_repo = 'o/r'", [])
        .unwrap();
    let client = Client::new(&m.url(), Some("t0k".into())).unwrap();
    let syncer = Syncer::new(s.clone(), client, &cfg);
    (d, s, syncer)
}

fn pr_item(n: u64, updated: &str) -> Value {
    json!({"number": n, "title": format!("PR {n}"), "state": "open", "updated_at": updated,
           "html_url": format!("https://github.com/o/r/pull/{n}"), "pull_request": {"url": "x"}})
}

fn issue_item(n: u64, updated: &str, state: &str) -> Value {
    json!({"number": n, "title": format!("Issue {n}"), "state": state, "updated_at": updated,
           "html_url": format!("https://github.com/o/r/issues/{n}")})
}

fn pull(m: &GhMock, n: u64, branch: &str, body: &str, etag: &str) {
    m.on(
        &format!("/repos/o/r/pulls/{n}"),
        200,
        &[("etag", etag)],
        &json!({"number": n, "title": format!("PR {n}"), "state": "open", "merged_at": null,
                "html_url": format!("https://github.com/o/r/pull/{n}"),
                "head": {"ref": branch}, "body": body})
        .to_string(),
    );
}

fn list(m: &GhMock, items: Vec<Value>, etag: &str) {
    m.on(
        LIST,
        200,
        &[("etag", etag)],
        &Value::Array(items).to_string(),
    );
}

fn count(d: &TempDir, q: &str) -> i64 {
    raw(&db_path(d)).query_row(q, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn first_poll_stores_cursor() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    list(
        &m,
        vec![
            pr_item(5, "2026-12-01T00:00:00Z"),
            issue_item(6, "2026-12-01T00:00:01Z", "open"),
        ],
        "\"e1\"",
    );
    pull(&m, 5, "cat-1-x", "", "\"p5\"");
    m.json("/repos/o/r/pulls/5/commits", json!([]));
    let r = sy.run_cycle(now()).await;
    assert_eq!(r.failed, vec![]);
    assert_eq!(
        get_task(&s, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .links
            .len(),
        1
    );
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.etag.as_deref(), Some("\"e1\""));
    assert_eq!(c.since.as_deref(), Some("2026-12-01T00:00:01Z"));
    let first = &m.requests()[0];
    assert!(
        first
            .path_and_query
            .contains("state=all&sort=updated&direction=asc&per_page=100"),
        "{first:?}"
    );
    assert!(!first.path_and_query.contains("since="));
}

#[tokio::test]
async fn unchanged_repo_is_304() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    list(
        &m,
        vec![issue_item(6, "2026-12-01T00:00:01Z", "open")],
        "\"e1\"",
    );
    sy.run_cycle(now()).await;
    let events = count(&d, "SELECT count(*) FROM events");
    m.on(LIST, 304, &[], "");
    let r = sy.run_cycle(later(300)).await;
    assert!(r.failed.is_empty());
    let last = m
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path_and_query.starts_with(LIST))
        .unwrap();
    assert_eq!(last.if_none_match.as_deref(), Some("\"e1\""));
    assert!(
        last.path_and_query.contains("since=2026-12-01T00:00:01Z"),
        "{last:?}"
    );
    assert_eq!(count(&d, "SELECT count(*) FROM events"), events);
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.failures, 0);
    assert_eq!(
        c.last_polled_at.as_deref(),
        Some("2027-01-15T08:05:00.000Z")
    );
    assert_eq!(c.etag.as_deref(), Some("\"e1\""));
}

#[tokio::test]
async fn pagination_followed() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    let next = format!("<{}/repositories/1/issues?page=2>; rel=\"next\"", m.url());
    m.on(
        LIST,
        200,
        &[("etag", "\"e1\""), ("link", &next)],
        &json!([issue_item(6, "2026-12-01T00:00:01Z", "open")]).to_string(),
    );
    m.json(
        "/repositories/1/issues",
        json!([issue_item(7, "2026-12-02T00:00:00Z", "open")]),
    );
    sy.run_cycle(now()).await;
    assert_eq!(m.requested("/repositories/1/issues"), 1);
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.since.as_deref(), Some("2026-12-02T00:00:00Z"));
}

#[tokio::test]
async fn boundary_item_reprocessed_idempotently() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    list(&m, vec![pr_item(5, "2026-12-01T00:00:00Z")], "\"e1\"");
    pull(&m, 5, "cat-1-x", "", "\"p5\"");
    m.json("/repos/o/r/pulls/5/commits", json!([]));
    m.json("/repos/o/r/pulls/7/commits", json!([]));
    sy.run_cycle(now()).await;
    list(
        &m,
        vec![
            pr_item(5, "2026-12-01T00:00:00Z"),
            pr_item(7, "2026-12-02T00:00:00Z"),
        ],
        "\"e2\"",
    );
    pull(&m, 7, "cat-2-y", "", "\"p7\"");
    sy.run_cycle(later(300)).await;
    sy.run_cycle(later(600)).await;
    assert_eq!(
        count(&d, "SELECT count(*) FROM links WHERE external_id = '5'"),
        1
    );
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'create'"
        ),
        2
    );
    let p5: Vec<_> = m
        .requests()
        .into_iter()
        .filter(|r| r.path_and_query == "/repos/o/r/pulls/5")
        .collect();
    assert!(p5.len() >= 2);
    assert_eq!(p5[1].if_none_match.as_deref(), Some("\"p5\""));
}

#[tokio::test]
async fn rate_limited_backs_off_and_skips() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    let reset = (jiff::Timestamp::now().as_second() + 120).to_string();
    m.on(
        LIST,
        403,
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
        ],
        "{}",
    );
    let r = sy.run_cycle(now()).await;
    assert_eq!(r.failed.len(), 1);
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.failures, 1);
    assert!(c.backoff_until.unwrap().as_str() >= "2027-01-15T08:01:55.000Z");
    let before = m.requests().len();
    sy.run_cycle(later(60)).await;
    assert_eq!(m.requests().len(), before);
}

#[tokio::test]
async fn server_error_backs_off_exponentially() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    m.on(LIST, 500, &[], "");
    sy.run_cycle(now()).await;
    sy.run_cycle(later(61)).await;
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.failures, 2);
    assert_eq!(c.backoff_until.as_deref(), Some("2027-01-15T08:03:01.000Z"));
    assert!(c.last_error.unwrap().contains("500"));
}

#[tokio::test]
async fn unauthorized_backs_off() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    m.on(LIST, 401, &[], "{}");
    sy.run_cycle(now()).await;
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert!(c.last_error.unwrap().contains("401"));
    assert!(get_task(&s, &key("CAT-1"), 0, None).await.is_ok());
}

#[tokio::test]
async fn one_repo_failing_does_not_stop_others() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    project(&s, "DOG").await;
    raw(&db_path(&d))
        .execute(
            "UPDATE projects SET default_repo = 'o/a' WHERE key = 'DOG'",
            [],
        )
        .unwrap();
    m.on("/repos/o/a/issues?", 500, &[], "");
    list(
        &m,
        vec![issue_item(6, "2026-12-01T00:00:01Z", "open")],
        "\"e1\"",
    );
    let r = sy.run_cycle(now()).await;
    assert_eq!(r.repos, 2);
    assert_eq!(r.failed.len(), 1);
    assert_eq!(r.failed[0].0, "o/a");
    assert_eq!(
        sync::cursor(&s, "o/r").await.unwrap().etag.as_deref(),
        Some("\"e1\"")
    );
}

#[tokio::test]
async fn trailer_needs_commits_fetch() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    list(
        &m,
        vec![
            pr_item(5, "2026-12-01T00:00:00Z"),
            pr_item(8, "2026-12-01T00:00:01Z"),
        ],
        "\"e1\"",
    );
    pull(&m, 5, "main", "", "\"p5\"");
    m.json(
        "/repos/o/r/pulls/5/commits",
        json!([{"commit": {"message": "x\n\nTask: CAT-2"}}]),
    );
    pull(&m, 8, "main", "", "\"p8\"");
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'pr', 'o/r', '8')",
            [],
        )
        .unwrap();
    sy.run_cycle(now()).await;
    let l = get_task(&s, &key("CAT-2"), 0, None).await.unwrap().links;
    assert_eq!(l[0].source, catnap::core::links::Source::Trailer);
    assert_eq!(m.requested("/repos/o/r/pulls/8/commits"), 0);
}

#[tokio::test]
async fn unsynced_link_filled() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/r', '3')",
            [],
        )
        .unwrap();
    m.on(LIST, 304, &[], "");
    m.json(
        "/repos/o/r/issues/3",
        json!({"number":3,"title":"Bug","state":"open","html_url":"u3"}),
    );
    sy.run_cycle(now()).await;
    let l = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().links;
    assert_eq!(l[0].title.as_deref(), Some("Bug"));
}

#[tokio::test]
async fn sync_project_limits_to_10s_and_refreshes_commits() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    let sha = "abcdef1234567890abcdef1234567890abcdef12";
    raw(&db_path(&d))
        .execute(&format!("INSERT INTO links (task_id, kind, repo, external_id, synced_at) VALUES (1, 'commit', 'o/r', '{sha}', '2026-01-01T00:00:00.000Z')"), [])
        .unwrap();
    m.on(LIST, 304, &[], "");
    m.json(
        &format!("/repos/o/r/commits/{sha}"),
        json!({"sha": sha, "html_url": "uc", "commit": {"message": "Fix"}}),
    );
    let cat = ProjectKey::parse("CAT").unwrap();
    let r = sy.sync_project(&cat, now()).await.unwrap();
    assert_eq!(r.repos, 1);
    assert_eq!(m.requested(&format!("/repos/o/r/commits/{sha}")), 1);
    match sy.sync_project(&cat, now()).await {
        Err(SyncNowError::TooSoon { wait_secs }) => {
            assert!((1..=10).contains(&wait_secs), "{wait_secs}")
        }
        other => panic!("{other:?}"),
    }
    let (_d2, s2) = store();
    let off = Syncer::new(s2, Client::new(&m.url(), None).unwrap(), &Github::default());
    assert!(matches!(
        off.sync_project(&cat, now()).await,
        Err(SyncNowError::Off)
    ));
}

#[tokio::test]
async fn automation_end_to_end() {
    let m = GhMock::start().await;
    let cfg = Github {
        auto_start_on_pr_open: true,
        ..Github::default()
    };
    let (_d, s, sy) = setup(&m, cfg).await;
    list(&m, vec![pr_item(5, "2026-12-01T00:00:00Z")], "\"e1\"");
    pull(&m, 5, "cat-1-x", "", "\"p5\"");
    m.json("/repos/o/r/pulls/5/commits", json!([]));
    sy.run_cycle(now()).await;
    assert_eq!(
        get_task(&s, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .task
            .status,
        Status::Doing
    );
}

#[tokio::test]
async fn unlinked_pr_outside_default_repo_not_fetched() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute_batch(
            "UPDATE projects SET default_repo = NULL;
             INSERT INTO links (task_id, kind, repo, external_id, synced_at)
               VALUES (1, 'issue', 'o/r', '1', '2026-12-01T00:00:00.000Z');",
        )
        .unwrap();
    list(&m, vec![pr_item(5, "2026-12-01T00:00:01Z")], "\"e1\"");
    pull(&m, 5, "cat-2-x", "", "\"p5\"");
    let r = sy.run_cycle(now()).await;
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert_eq!(m.requested("/repos/o/r/pulls/5"), 0);
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 1);
}

#[tokio::test]
async fn walk_failure_keeps_page_progress() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    let next = format!("<{}/repositories/1/issues?page=2>; rel=\"next\"", m.url());
    m.on(
        LIST,
        200,
        &[("etag", "\"e1\""), ("link", &next)],
        &json!([issue_item(6, "2026-12-01T00:00:01Z", "open")]).to_string(),
    );
    m.on("/repositories/1/issues", 500, &[], "");
    sy.run_cycle(now()).await;
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.failures, 1);
    assert_eq!(c.since.as_deref(), Some("2026-12-01T00:00:01Z"));
    assert_eq!(c.etag, None);
}

#[tokio::test]
async fn endless_next_links_stop_at_page_cap() {
    let m = GhMock::start().await;
    let (_d, s, sy) = setup(&m, Github::default()).await;
    let next = format!("<{}/repositories/1/issues?page=2>; rel=\"next\"", m.url());
    let page = json!([issue_item(6, "2026-12-01T00:00:01Z", "open")]).to_string();
    m.on(LIST, 200, &[("etag", "\"e1\""), ("link", &next)], &page);
    m.on("/repositories/1/issues", 200, &[("link", &next)], &page);
    let r = tokio::time::timeout(std::time::Duration::from_secs(20), sy.run_cycle(now()))
        .await
        .expect("cycle must end");
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert!(m.requested("/repositories/1/issues") < 20);
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert_eq!(c.since.as_deref(), Some("2026-12-01T00:00:01Z"));
    assert_eq!(c.etag, None);
}

#[tokio::test]
async fn unsynced_links_respect_backoff_and_stop_on_404() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute_batch(
            "UPDATE projects SET default_repo = NULL;
             INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/r', '3');
             INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/gone', '4');
             INSERT INTO sync_cursors (repo, failures, backoff_until) VALUES ('o/r', 1, '2099-01-01T00:00:00.000Z');",
        )
        .unwrap();
    m.on("/repos/o/gone/issues?", 304, &[], "");
    sy.run_cycle(now()).await;
    sy.run_cycle(later(600)).await;
    assert_eq!(m.requested("/repos/o/r/issues/3"), 0);
    assert_eq!(m.requested("/repos/o/gone/issues/4"), 1);
    let state: Option<String> = raw(&db_path(&d))
        .query_row(
            "SELECT external_state FROM links WHERE external_id = '4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state.as_deref(), Some("not_found"));
    let _ = s;
}

const SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";

#[tokio::test]
async fn unsynced_commit_link_filled_by_background_poll() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'commit', 'o/r', ?1)",
            [SHA],
        )
        .unwrap();
    m.on(LIST, 304, &[], "");
    m.json(
        &format!("/repos/o/r/commits/{SHA}"),
        json!({"sha": SHA, "html_url": "https://github.com/o/r/commit/x", "commit": {"message": "Fix"}}),
    );
    sy.run_cycle(now()).await;
    assert_eq!(
        count(&d, "SELECT count(*) FROM links WHERE synced_at IS NULL"),
        0
    );
    sy.run_cycle(later(600)).await;
    assert_eq!(
        m.requested(&format!("/repos/o/r/commits/{SHA}")),
        1,
        "synced commits are not refetched every cycle"
    );
}

const SHA256: &str = "abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890";

fn commit_ids(d: &tempfile::TempDir) -> Vec<String> {
    raw(&db_path(d))
        .prepare("SELECT external_id FROM links ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn partial_sha256_corrected_on_sync() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'commit', 'o/r', ?1)",
            [SHA],
        )
        .unwrap();
    m.on(LIST, 304, &[], "");
    m.json(
        &format!("/repos/o/r/commits/{SHA}"),
        json!({"sha": SHA256, "html_url": "uc", "commit": {"message": "Fix"}}),
    );
    sy.run_cycle(now()).await;
    assert_eq!(commit_ids(&d), [SHA256]);
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM links WHERE external_title = 'Fix' AND synced_at IS NOT NULL"
        ),
        1
    );
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'update' AND actor = 'github' AND diff LIKE '%external_id%'"
        ),
        1
    );
}

#[tokio::test]
async fn partial_sha256_removed_when_full_link_exists() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    let c = raw(&db_path(&d));
    for id in [SHA, SHA256] {
        c.execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'commit', 'o/r', ?1)",
            [id],
        )
        .unwrap();
        m.json(
            &format!("/repos/o/r/commits/{id}"),
            json!({"sha": SHA256, "html_url": "uc", "commit": {"message": "Fix"}}),
        );
    }
    m.on(LIST, 304, &[], "");
    sy.run_cycle(now()).await;
    assert_eq!(commit_ids(&d), [SHA256]);
    assert_eq!(
        count(&d, "SELECT count(*) FROM links WHERE synced_at IS NOT NULL"),
        1
    );
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'delete' AND actor = 'github'"
        ),
        1
    );
}

#[tokio::test]
async fn bad_sha_from_github_keeps_stored_id() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'commit', 'o/r', ?1)",
            [SHA],
        )
        .unwrap();
    m.on(LIST, 304, &[], "");
    m.json(
        &format!("/repos/o/r/commits/{SHA}"),
        json!({"sha": format!("{SHA}ff"), "html_url": "uc", "commit": {"message": "Fix"}}),
    );
    sy.run_cycle(now()).await;
    assert_eq!(commit_ids(&d), [SHA]);
}

#[tokio::test]
async fn unsynced_rate_limit_backs_off_repo() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute_batch(
            "UPDATE projects SET default_repo = NULL;
             INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/r', '3');
             INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'issue', 'o/r', '4');",
        )
        .unwrap();
    m.on(LIST, 304, &[], "");
    m.on(
        "/repos/o/r/issues/3",
        403,
        &[("x-ratelimit-remaining", "0"), ("retry-after", "120")],
        "{}",
    );
    sy.run_cycle(now()).await;
    assert_eq!(m.requested("/repos/o/r/issues/4"), 0);
    let c = sync::cursor(&s, "o/r").await.unwrap();
    assert!(c.backoff_until.is_some());
    assert!(c.last_error.unwrap().contains("rate limited"));
}

#[tokio::test]
async fn non_default_repo_never_auto_links() {
    let m = GhMock::start().await;
    let (d, _s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute_batch(
            "UPDATE projects SET default_repo = NULL;
             INSERT INTO links (task_id, kind, repo, external_id, source, synced_at)
               VALUES (1, 'pr', 'o/r', '5', 'branch', '2026-12-01T00:00:00.000Z');
             INSERT INTO links (task_id, kind, repo, external_id, source, synced_at, dismissed_at)
               VALUES (1, 'pr', 'o/r', '6', 'branch', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');",
        )
        .unwrap();
    list(
        &m,
        vec![
            pr_item(5, "2026-12-01T00:00:01Z"),
            pr_item(6, "2026-12-01T00:00:02Z"),
        ],
        "\"e1\"",
    );
    pull(&m, 5, "cat-2-x", "", "\"p5\"");
    pull(&m, 6, "cat-2-y", "", "\"p6\"");
    let r = sy.run_cycle(now()).await;
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert_eq!(m.requested("/repos/o/r/pulls/6"), 0);
    assert_eq!(m.requested("/repos/o/r/pulls/5/commits"), 0);
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 2);
}

#[tokio::test]
async fn commit_only_repo_failure_clears_on_success() {
    let m = GhMock::start().await;
    let (d, s, sy) = setup(&m, Github::default()).await;
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'commit', 'o/c', ?1)",
            [SHA],
        )
        .unwrap();
    m.on(LIST, 304, &[], "");
    let path = format!("/repos/o/c/commits/{SHA}");
    m.on(&path, 500, &[], "");
    sy.run_cycle(now()).await;
    assert_eq!(sync::cursor(&s, "o/c").await.unwrap().failures, 1);
    m.json(
        &path,
        json!({"sha": SHA, "html_url": "https://github.com/o/c/commit/x", "commit": {"message": "Fix"}}),
    );
    sy.run_cycle(later(120)).await;
    let c = sync::cursor(&s, "o/c").await.unwrap();
    assert_eq!((c.failures, c.backoff_until, c.last_error), (0, None, None));
}
