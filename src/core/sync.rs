//! The database side of GitHub sync: cursors, mirrored item state, auto-links and opt-in status changes.
use std::future::Future;

use jiff::Timestamp;
use serde::Serialize;

use crate::core::autolink::{PrText, candidates};
use crate::core::events::Diff;
use crate::core::links::{Fetched, Link, delete_manual, is_full_sha, to_link};
use crate::core::store::links::{self as ldb, LinkRow, Mirror};
use crate::core::store::{self, Store, Tx};
use crate::core::tasks::{TaskPatch, update_task};
use crate::core::types::{ProjectKey, Status, TaskKey, utc_string};
use crate::core::{Actor, Ctx, Error};

const MAX_BACKOFF_SECS: u64 = 3600;
const FIRST_BACKOFF_SECS: u64 = 60;

#[derive(Debug, Clone, Serialize)]
pub struct Cursor {
    pub repo: String,
    pub etag: Option<String>,
    /// High-water mark: the newest `updated_at` processed, sent as `since`.
    pub since: Option<String>,
    pub failures: i64,
    pub backoff_until: Option<String>,
    pub last_polled_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PrState {
    pub repo: String,
    pub number: u64,
    pub title: String,
    /// `open`, `closed` or `merged`.
    pub state: String,
    pub url: String,
    pub branch: String,
    pub body: String,
    pub etag: Option<String>,
    /// `None` when the commits were not fetched, so the trailer rule is skipped.
    pub commit_messages: Option<Vec<String>>,
    /// False outside a live project's default repo: the PR's links are mirrored and automated, never added.
    pub auto_link: bool,
}

#[derive(Debug, Clone)]
pub struct IssueState {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
}

/// The opt-in status changes of spec 9, both off by default.
#[derive(Debug, Clone, Copy, Default)]
pub struct Automation {
    pub start_on_pr_open: bool,
    pub complete_on_merge: bool,
}

#[derive(Debug, Default)]
pub struct Applied {
    pub linked: Vec<TaskKey>,
    pub status_changed: Vec<TaskKey>,
    pub conflicts: Vec<TaskKey>,
}

pub enum Retry<T> {
    Done(T),
    GaveUp,
}

#[derive(Clone, Copy)]
enum Trigger<'a> {
    Pr(&'a str),
    Issue(&'a str),
}

fn github() -> Ctx {
    Ctx {
        user_id: 1,
        actor: Actor::Github,
    }
}

pub async fn repos_to_poll(
    store: &Store,
    project: Option<&ProjectKey>,
) -> Result<Vec<String>, Error> {
    let project = project.map(|p| p.as_str().to_string());
    store
        .read(move |c| store::sync::repos_to_poll(c, project.as_deref()))
        .await
}

pub async fn cursor(store: &Store, repo: &str) -> Result<Cursor, Error> {
    let repo = repo.to_string();
    store.read(move |c| store::sync::cursor(c, &repo)).await
}

pub async fn cursors(store: &Store) -> Result<Vec<Cursor>, Error> {
    store.read(store::sync::cursors).await
}

/// Cursor rows are polling bookkeeping, like sessions: written under `BEGIN IMMEDIATE`, without events.
pub async fn record_success(
    store: &Store,
    repo: &str,
    etag: Option<String>,
    since: Option<String>,
    now: Timestamp,
) -> Result<(), Error> {
    let repo = repo.to_string();
    store
        .write(&github(), move |tx| {
            let mut c = store::sync::cursor(tx.conn(), &repo)?;
            c.etag = etag;
            c.since = since;
            c.failures = 0;
            c.backoff_until = None;
            c.last_error = None;
            c.last_polled_at = Some(utc_string(now));
            store::sync::save_cursor(tx.conn(), &c)
        })
        .await
}

/// Counts a failure and backs off exponentially (60 s doubling, at most an hour), or longer if GitHub asked.
pub async fn record_failure(
    store: &Store,
    repo: &str,
    reason: &str,
    min_wait_secs: u64,
    now: Timestamp,
) -> Result<Cursor, Error> {
    let (repo, reason) = (repo.to_string(), reason.to_string());
    store
        .write(&github(), move |tx| {
            let mut c = store::sync::cursor(tx.conn(), &repo)?;
            c.failures += 1;
            let exp = u32::try_from(c.failures - 1).unwrap_or(u32::MAX).min(16);
            let wait = FIRST_BACKOFF_SECS
                .saturating_mul(1 << exp)
                .min(MAX_BACKOFF_SECS)
                .max(min_wait_secs);
            let until = now
                .checked_add(jiff::SignedDuration::from_secs(
                    i64::try_from(wait).unwrap_or(i64::MAX),
                ))
                .unwrap_or(now);
            c.backoff_until = Some(utc_string(until));
            c.last_error = Some(reason);
            c.last_polled_at = Some(utc_string(now));
            store::sync::save_cursor(tx.conn(), &c)?;
            Ok(c)
        })
        .await
}

fn mirror(tx: &mut Tx, rows: &[LinkRow], m: &Mirror) -> Result<(), Error> {
    for row in rows.iter().filter(|r| r.dismissed_at.is_none()) {
        let mut diff = Diff::default();
        diff.field("external_title", &row.title.as_deref(), &Some(m.title));
        diff.field("external_state", &row.state.as_deref(), &m.state);
        ldb::set_mirror(tx.conn(), row.id, m)?;
        if !diff.is_empty() {
            tx.event("link", row.id, "update", Some(&diff), None)?;
        }
    }
    Ok(())
}

fn visible_task_ids(rows: &[LinkRow]) -> Vec<i64> {
    let mut ids: Vec<i64> = rows
        .iter()
        .filter(|r| r.dismissed_at.is_none())
        .map(|r| r.task_id)
        .collect();
    ids.dedup();
    ids
}

fn auto_link(tx: &mut Tx, pr: &PrState, number: &str, m: &Mirror) -> Result<Vec<TaskKey>, Error> {
    let text = PrText {
        branch: &pr.branch,
        title: &pr.title,
        body: &pr.body,
        commit_messages: pr.commit_messages.as_deref(),
    };
    let mut linked = Vec::new();
    for (k, source) in candidates(&text) {
        let Ok(key) = TaskKey::parse(&k) else {
            continue;
        };
        let Some(task_id) = store::sync::live_task(tx.conn(), key.project.as_str(), key.seq)?
        else {
            continue;
        };
        let Some(id) =
            store::sync::insert_auto(tx.conn(), task_id, "pr", &pr.repo, number, source.as_str())?
        else {
            continue;
        };
        ldb::set_mirror(tx.conn(), id, m)?;
        let mut diff = Diff::default();
        diff.field("task", &None, &Some(key.to_string()));
        diff.field("kind", &None, &Some("pr"));
        diff.field("repo", &None, &Some(pr.repo.as_str()));
        diff.field("external_id", &None, &Some(number));
        diff.field("source", &None, &Some(source.as_str()));
        tx.event("link", id, "create", Some(&diff), None)?;
        linked.push(key);
    }
    Ok(linked)
}

/// Mirrors a PR onto its links, auto-links it when it has no manual link, then runs the opt-in automation.
pub async fn apply_pr(store: &Store, pr: PrState, auto: Automation) -> Result<Applied, Error> {
    let number = pr.number.to_string();
    let p = pr.clone();
    let (linked, ids) = store
        .write(&github(), move |tx| {
            let rows = store::sync::item_links(tx.conn(), &p.repo, "pr", &number)?;
            let m = Mirror {
                url: &p.url,
                title: &p.title,
                state: Some(&p.state),
                etag: p.etag.as_deref(),
            };
            mirror(tx, &rows, &m)?;
            let linked = if !p.auto_link || rows.iter().any(|r| r.source == "manual") {
                Vec::new()
            } else {
                auto_link(tx, &p, &number, &m)?
            };
            let rows = store::sync::item_links(tx.conn(), &p.repo, "pr", &number)?;
            Ok((linked, visible_task_ids(&rows)))
        })
        .await?;
    let mut applied = automate_all(
        store,
        &ids,
        Trigger::Pr(&pr.state),
        auto,
        &format!("PR {}#{}", pr.repo, pr.number),
    )
    .await?;
    applied.linked = linked;
    Ok(applied)
}

/// Mirrors an issue onto its links and runs the auto-complete rule. Issues are never auto-linked.
pub async fn apply_issue(
    store: &Store,
    issue: IssueState,
    auto: Automation,
) -> Result<Applied, Error> {
    let number = issue.number.to_string();
    let i = issue.clone();
    let ids = store
        .write(&github(), move |tx| {
            let rows = store::sync::item_links(tx.conn(), &i.repo, "issue", &number)?;
            let m = Mirror {
                url: &i.url,
                title: &i.title,
                state: Some(&i.state),
                etag: None,
            };
            mirror(tx, &rows, &m)?;
            Ok(visible_task_ids(&rows))
        })
        .await?;
    let what = format!("issue {}#{}", issue.repo, issue.number);
    automate_all(store, &ids, Trigger::Issue(&issue.state), auto, &what).await
}

async fn automate_all(
    store: &Store,
    ids: &[i64],
    trigger: Trigger<'_>,
    auto: Automation,
    what: &str,
) -> Result<Applied, Error> {
    let mut applied = Applied::default();
    let wanted = match trigger {
        Trigger::Pr("open") => auto.start_on_pr_open,
        Trigger::Pr("merged") | Trigger::Issue("closed") => auto.complete_on_merge,
        _ => false,
    };
    if !wanted {
        return Ok(applied);
    }
    for &id in ids {
        match with_one_retry(|_| try_automate(store, id, trigger, auto)).await? {
            Retry::Done(Some(key)) => applied.status_changed.push(key),
            Retry::Done(None) => {}
            Retry::GaveUp => {
                let key = task_key(store, id).await?;
                record_sync_conflict(store, &key, what).await?;
                applied.conflicts.push(key);
            }
        }
    }
    Ok(applied)
}

async fn task_key(store: &Store, id: i64) -> Result<TaskKey, Error> {
    let row = store
        .read(move |c| store::tasks::get_by_id(c, id))
        .await?
        .ok_or_else(|| Error::NotFound(format!("task {id} not found")))?;
    TaskKey::parse(&row.key)
}

/// Reads the task, decides, and writes with `expected_revision` from that read (spec 9).
async fn try_automate(
    store: &Store,
    id: i64,
    trigger: Trigger<'_>,
    auto: Automation,
) -> Result<Option<TaskKey>, Error> {
    let read = store
        .read(move |c| {
            let Some(row) = store::tasks::get_by_id(c, id)? else {
                return Ok(None);
            };
            let states = ldb::states_of_task(c, id)?;
            Ok(Some((row, states)))
        })
        .await?;
    let Some((row, states)) = read else {
        return Ok(None);
    };
    if row.archived_at.is_some() {
        return Ok(None);
    }
    let status = Status::parse(&row.status)?;
    let Some(target) = decide(trigger, status, &states, auto) else {
        return Ok(None);
    };
    let key = TaskKey::parse(&row.key)?;
    let patch = TaskPatch {
        expected_revision: Some(row.revision),
        status: Some(target),
        ..Default::default()
    };
    update_task(store, &github(), &key, patch).await?;
    Ok(Some(key))
}

fn decide(
    trigger: Trigger,
    status: Status,
    states: &[(String, Option<String>)],
    auto: Automation,
) -> Option<Status> {
    match trigger {
        Trigger::Pr("open")
            if auto.start_on_pr_open && matches!(status, Status::Backlog | Status::Todo) =>
        {
            Some(Status::Doing)
        }
        Trigger::Pr("merged") | Trigger::Issue("closed")
            if auto.complete_on_merge && status == Status::Doing =>
        {
            // A PR closed without merging is abandoned work: it neither completes the task nor blocks a redo.
            let settled = |(kind, state): &(String, Option<String>)| match kind.as_str() {
                "pr" => matches!(state.as_deref(), Some("merged" | "closed")),
                _ => state.as_deref() == Some("closed"),
            };
            let delivered = |(kind, state): &(String, Option<String>)| match kind.as_str() {
                "pr" => state.as_deref() == Some("merged"),
                _ => state.as_deref() == Some("closed"),
            };
            (states.iter().all(settled) && states.iter().any(delivered)).then_some(Status::Done)
        }
        _ => None,
    }
}

/// Runs `f` once, and once more if it reports a revision conflict; a second conflict gives up.
pub async fn with_one_retry<T, F, Fut>(mut f: F) -> Result<Retry<T>, Error>
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    for attempt in 0..2 {
        match f(attempt).await {
            Ok(v) => return Ok(Retry::Done(v)),
            Err(Error::Conflict { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Retry::GaveUp)
}

pub async fn record_sync_conflict(store: &Store, key: &TaskKey, what: &str) -> Result<(), Error> {
    let key = key.clone();
    let note = format!("gave up changing the status after two revision conflicts ({what})");
    store
        .write(&github(), move |tx| {
            let id = crate::core::tasks::find_task(tx.conn(), &key)?.id;
            tx.event("task", id, "sync_conflict", None, Some(&note))?;
            Ok(())
        })
        .await
}

pub async fn has_manual_link(store: &Store, repo: &str, number: u64) -> Result<bool, Error> {
    let repo = repo.to_string();
    store
        .read(move |c| {
            let rows = store::sync::item_links(c, &repo, "pr", &number.to_string())?;
            Ok(rows.iter().any(|r| r.source == "manual"))
        })
        .await
}

/// Auto-linking only runs for a live project's default repo (spec 9); other repos only refresh existing links.
pub async fn is_default_repo(store: &Store, repo: &str) -> Result<bool, Error> {
    let repo = repo.to_string();
    store
        .read(move |c| store::sync::is_default_repo(c, &repo))
        .await
}

pub async fn has_pr_link(store: &Store, repo: &str, number: u64) -> Result<bool, Error> {
    let repo = repo.to_string();
    store
        .read(move |c| {
            let rows = store::sync::item_links(c, &repo, "pr", &number.to_string())?;
            Ok(rows.iter().any(|r| r.dismissed_at.is_none()))
        })
        .await
}

/// Clears a repo's failure state after a link refresh succeeds, keeping its poll position.
pub async fn clear_failures(store: &Store, repo: &str) -> Result<(), Error> {
    let repo = repo.to_string();
    store
        .write(&github(), move |tx| {
            let mut c = store::sync::cursor(tx.conn(), &repo)?;
            c.failures = 0;
            c.backoff_until = None;
            c.last_error = None;
            store::sync::save_cursor(tx.conn(), &c)
        })
        .await
}

/// Keeps the high-water mark of fully processed pages after a failed or capped walk; the old ETag no longer matches.
pub async fn save_progress(store: &Store, repo: &str, since: Option<String>) -> Result<(), Error> {
    let repo = repo.to_string();
    store
        .write(&github(), move |tx| {
            let mut c = store::sync::cursor(tx.conn(), &repo)?;
            c.etag = None;
            c.since = since;
            store::sync::save_cursor(tx.conn(), &c)
        })
        .await
}

/// Marks a link whose item GitHub no longer has, so it stops being retried.
pub async fn mark_link_missing(store: &Store, link_id: i64) -> Result<(), Error> {
    store
        .write(&github(), move |tx| {
            let row = ldb::get(tx.conn(), link_id)?
                .ok_or_else(|| Error::NotFound(format!("link {link_id} not found")))?;
            let (url, title) = (
                row.url.clone().unwrap_or_default(),
                row.title.clone().unwrap_or_default(),
            );
            let etag = row.etag.clone();
            let m = Mirror {
                url: &url,
                title: &title,
                state: Some("not_found"),
                etag: etag.as_deref(),
            };
            mirror(tx, &[row], &m)
        })
        .await
}

pub async fn pr_etag(store: &Store, repo: &str, number: u64) -> Result<Option<String>, Error> {
    let repo = repo.to_string();
    store
        .read(move |c| {
            let rows = store::sync::item_links(c, &repo, "pr", &number.to_string())?;
            Ok(rows.into_iter().find_map(|r| r.etag))
        })
        .await
}

pub async fn unsynced_links(
    store: &Store,
    project: Option<&ProjectKey>,
    include_commits: bool,
) -> Result<Vec<Link>, Error> {
    let project = project.map(|p| p.as_str().to_string());
    store
        .read(move |c| {
            store::sync::unsynced(c, project.as_deref(), include_commits)?
                .into_iter()
                .map(to_link)
                .collect()
        })
        .await
}

fn is_partial_sha(row: &LinkRow, full: &str) -> bool {
    row.kind == "commit"
        && row.external_id != full
        && is_full_sha(full)
        && full.starts_with(&row.external_id)
}

/// Replaces an abbreviated SHA-256 stored while GitHub was unreachable (spec 9). Returns `false`
/// if the task already links the full SHA, in which case the abbreviated link is deleted.
fn complete_sha(tx: &mut Tx, row: &LinkRow, full: &str) -> Result<bool, Error> {
    if ldb::find(tx.conn(), row.task_id, &row.kind, &row.repo, full)?.is_some() {
        delete_manual(tx, row)?;
        return Ok(false);
    }
    let mut diff = Diff::default();
    diff.field("external_id", row.external_id.as_str(), full);
    ldb::set_external_id(tx.conn(), row.id, full)?;
    tx.event("link", row.id, "update", Some(&diff), None)?;
    Ok(true)
}

pub async fn refresh_link(store: &Store, link_id: i64, f: Fetched) -> Result<(), Error> {
    store
        .write(&github(), move |tx| {
            let row = ldb::get(tx.conn(), link_id)?
                .ok_or_else(|| Error::NotFound(format!("link {link_id} not found")))?;
            if is_partial_sha(&row, &f.external_id) && !complete_sha(tx, &row, &f.external_id)? {
                return Ok(());
            }
            let m = Mirror {
                url: &f.url,
                title: &f.title,
                state: f.state.as_deref(),
                etag: f.etag.as_deref(),
            };
            mirror(tx, &[row], &m)
        })
        .await
}
