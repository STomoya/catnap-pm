use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde_json::Value;

use crate::config;
use crate::core::Error;
use crate::core::links::FetchOutcome;
use crate::core::store::Store;
use crate::core::sync::{self, Automation, IssueState, PrState};
use crate::core::types::{ProjectKey, utc_string};
use crate::github::fetch::pr_state;
use crate::github::{Client, GhError, Resp};

const POLL_TIMEOUT: Duration = Duration::from_secs(30);
// Bounds one repo's walk per cycle (with the lock held); the saved `since` resumes the rest next cycle.
const MAX_PAGES: usize = 10;
/// Spec 8: Sync now runs at most once every 10 seconds.
const SYNC_NOW_EVERY: Duration = Duration::from_secs(10);

/// Runs poll cycles for the worker and for Sync now, one at a time.
pub struct Syncer {
    store: Store,
    client: Client,
    auto: Automation,
    lock: tokio::sync::Mutex<()>,
    last_manual: Mutex<Option<Instant>>,
}

#[derive(Debug, Default)]
pub struct CycleReport {
    pub repos: usize,
    pub failed: Vec<(String, String)>,
}

#[derive(Debug)]
pub enum SyncNowError {
    Off,
    TooSoon { wait_secs: u64 },
    Core(Error),
}

enum PollError {
    Github(GhError),
    Core(Error),
    NotFound,
}

impl From<GhError> for PollError {
    fn from(e: GhError) -> Self {
        PollError::Github(e)
    }
}

impl From<Error> for PollError {
    fn from(e: Error) -> Self {
        PollError::Core(e)
    }
}

impl Syncer {
    pub fn new(store: Store, client: Client, cfg: &config::Github) -> Syncer {
        Syncer {
            store,
            client,
            auto: Automation {
                start_on_pr_open: cfg.auto_start_on_pr_open,
                complete_on_merge: cfg.auto_complete_on_merge,
            },
            lock: tokio::sync::Mutex::new(()),
            last_manual: Mutex::new(None),
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// One poll of every repo, plus links that never synced. Failures are recorded per repo, never raised.
    pub async fn run_cycle(&self, now: Timestamp) -> CycleReport {
        let _one_at_a_time = self.lock.lock().await;
        let mut report = self.poll_repos(None, now).await;
        if let Err(e) = self.refresh_unsynced(None, false, now).await {
            report.failed.push(("links".into(), e.to_string()));
        }
        report
    }

    /// Sync now for one project: its repos and every one of its commit links.
    pub async fn sync_project(
        &self,
        key: &ProjectKey,
        now: Timestamp,
    ) -> Result<CycleReport, SyncNowError> {
        if !self.client.enabled() {
            return Err(SyncNowError::Off);
        }
        self.claim_manual_slot()?;
        let _one_at_a_time = self.lock.lock().await;
        let report = self.poll_repos(Some(key), now).await;
        self.refresh_unsynced(Some(key), true, now)
            .await
            .map_err(SyncNowError::Core)?;
        Ok(report)
    }

    fn claim_manual_slot(&self) -> Result<(), SyncNowError> {
        let mut last = self
            .last_manual
            .lock()
            .map_err(|_| SyncNowError::Core(Error::Internal("sync-now lock poisoned".into())))?;
        if let Some(at) = *last {
            let elapsed = at.elapsed();
            if elapsed < SYNC_NOW_EVERY {
                let left = SYNC_NOW_EVERY - elapsed;
                return Err(SyncNowError::TooSoon {
                    wait_secs: left.as_secs() + u64::from(left.subsec_nanos() > 0),
                });
            }
        }
        *last = Some(Instant::now());
        Ok(())
    }

    async fn poll_repos(&self, project: Option<&ProjectKey>, now: Timestamp) -> CycleReport {
        let repos = match sync::repos_to_poll(&self.store, project).await {
            Ok(r) => r,
            Err(e) => {
                return CycleReport {
                    repos: 0,
                    failed: vec![("repos".into(), e.to_string())],
                };
            }
        };
        let mut report = CycleReport {
            repos: repos.len(),
            failed: Vec::new(),
        };
        for repo in repos {
            if let Err(reason) = self.poll_repo(&repo, now).await {
                tracing::warn!(repo = %repo, "GitHub sync failed: {reason}");
                report.failed.push((repo, reason));
            }
        }
        report
    }

    async fn poll_repo(&self, repo: &str, now: Timestamp) -> Result<(), String> {
        let cursor = sync::cursor(&self.store, repo)
            .await
            .map_err(|e| e.to_string())?;
        if cursor
            .backoff_until
            .as_ref()
            .is_some_and(|b| *b > utc_string(now))
        {
            return Ok(());
        }
        let mut progress = cursor.since.clone();
        match self.walk(repo, &cursor, &mut progress).await {
            Ok(Some((etag, since))) => {
                sync::record_success(&self.store, repo, etag, since, now).await
            }
            Ok(None) => {
                sync::record_success(&self.store, repo, cursor.etag, cursor.since, now).await
            }
            Err(e) => {
                if progress != cursor.since {
                    sync::save_progress(&self.store, repo, progress)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                let (reason, wait) = match e {
                    PollError::Github(GhError::RateLimited { retry_after_secs }) => (
                        format!("rate limited for {retry_after_secs} s"),
                        retry_after_secs,
                    ),
                    PollError::Github(g) => (g.to_string(), 0),
                    PollError::NotFound => ("GitHub answered 404".to_string(), 0),
                    PollError::Core(c) => (format!("internal error: {c}"), 0),
                };
                sync::record_failure(&self.store, repo, &reason, wait, now)
                    .await
                    .map_err(|e| e.to_string())?;
                return Err(reason);
            }
        }
        .map_err(|e| e.to_string())
    }

    /// Walks the changed-items list (spec 9 step 1); `None` means GitHub answered 304.
    /// `progress` tracks the newest `updated_at` of fully processed pages, so a failure resumes there.
    async fn walk(
        &self,
        repo: &str,
        c: &sync::Cursor,
        progress: &mut Option<String>,
    ) -> Result<Option<(Option<String>, Option<String>)>, PollError> {
        let auto_link = sync::is_default_repo(&self.store, repo).await?;
        let mut url =
            format!("/repos/{repo}/issues?state=all&sort=updated&direction=asc&per_page=100");
        if let Some(since) = &c.since {
            url.push_str(&format!("&since={since}"));
        }
        let (mut body, etag, mut next) = match self
            .client
            .get(&url, c.etag.as_deref(), POLL_TIMEOUT)
            .await?
        {
            Resp::NotModified => return Ok(None),
            Resp::Ok { body, etag, next } => (body, etag, next),
            Resp::NotFound | Resp::Unprocessable(_) => return Err(PollError::NotFound),
        };
        let mut high = c.since.clone();
        let mut pages = 0;
        loop {
            for item in body.as_array().map(Vec::as_slice).unwrap_or_default() {
                self.process(repo, item, auto_link).await?;
                if let Some(u) = item["updated_at"].as_str()
                    && high.as_deref().is_none_or(|h| u > h)
                {
                    high = Some(u.to_string());
                }
            }
            progress.clone_from(&high);
            pages += 1;
            let Some(n) = next.take() else { break };
            if pages >= MAX_PAGES {
                return Ok(Some((None, high)));
            }
            match self.client.get(&n, None, POLL_TIMEOUT).await? {
                Resp::Ok {
                    body: b, next: nx, ..
                } => {
                    body = b;
                    next = nx;
                }
                _ => return Err(PollError::NotFound),
            }
        }
        Ok(Some((etag, high)))
    }

    async fn process(&self, repo: &str, item: &Value, auto_link: bool) -> Result<(), PollError> {
        let Some(number) = item["number"].as_u64() else {
            return Ok(());
        };
        let text = |k: &str| item[k].as_str().unwrap_or_default().to_string();
        if item.get("pull_request").is_some_and(|p| !p.is_null()) {
            if !auto_link && !sync::has_pr_link(&self.store, repo, number).await? {
                return Ok(());
            }
            return self.process_pr(repo, number, auto_link).await;
        }
        let issue = IssueState {
            repo: repo.to_string(),
            number,
            title: text("title"),
            state: text("state"),
            url: text("html_url"),
        };
        sync::apply_issue(&self.store, issue, self.auto).await?;
        Ok(())
    }

    /// Spec 9 step 2: the PR's detail (conditional on the link's ETag) and, for the trailer rule, its commits.
    async fn process_pr(&self, repo: &str, number: u64, auto_link: bool) -> Result<(), PollError> {
        let etag = sync::pr_etag(&self.store, repo, number).await?;
        let path = format!("/repos/{repo}/pulls/{number}");
        let (b, etag) = match self
            .client
            .get(&path, etag.as_deref(), POLL_TIMEOUT)
            .await?
        {
            Resp::Ok { body, etag, .. } => (body, etag),
            Resp::NotModified | Resp::NotFound | Resp::Unprocessable(_) => return Ok(()),
        };
        let commit_messages =
            if !auto_link || sync::has_manual_link(&self.store, repo, number).await? {
                None
            } else {
                Some(self.commit_messages(repo, number).await?)
            };
        let text = |k: &str| b[k].as_str().unwrap_or_default().to_string();
        let pr = PrState {
            repo: repo.to_string(),
            number,
            title: text("title"),
            state: pr_state(&b),
            url: text("html_url"),
            branch: b["head"]["ref"].as_str().unwrap_or_default().to_string(),
            body: text("body"),
            etag,
            commit_messages,
            auto_link,
        };
        sync::apply_pr(&self.store, pr, self.auto).await?;
        Ok(())
    }

    // shortcut: first 100 commits only, page through Link if trailer misses are reported.
    async fn commit_messages(&self, repo: &str, number: u64) -> Result<Vec<String>, PollError> {
        let path = format!("/repos/{repo}/pulls/{number}/commits?per_page=100");
        let Resp::Ok { body, .. } = self.client.get(&path, None, POLL_TIMEOUT).await? else {
            return Ok(Vec::new());
        };
        Ok(body
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|c| c["commit"]["message"].as_str().map(str::to_string))
            .collect())
    }

    async fn refresh_unsynced(
        &self,
        project: Option<&ProjectKey>,
        include_commits: bool,
        now: Timestamp,
    ) -> Result<(), Error> {
        let now_s = utc_string(now);
        let mut backing_off = std::collections::HashMap::new();
        let mut failing = std::collections::HashSet::new();
        for link in sync::unsynced_links(&self.store, project, include_commits).await? {
            if !backing_off.contains_key(&link.repo) {
                let c = sync::cursor(&self.store, &link.repo).await?;
                let waiting = c.backoff_until.is_some_and(|b| b > now_s);
                if c.failures > 0 {
                    failing.insert(link.repo.clone());
                }
                backing_off.insert(link.repo.clone(), waiting);
            }
            if backing_off.get(&link.repo).copied().unwrap_or(false) {
                continue;
            }
            match self
                .client
                .fetch_item(&link.repo, link.kind, &link.external_id)
                .await
            {
                Ok(FetchOutcome::Found(f)) => {
                    sync::refresh_link(&self.store, link.id, f).await?;
                    self.clear_if_failing(&mut failing, &link.repo).await?;
                }
                Ok(FetchOutcome::NotFound) => {
                    sync::mark_link_missing(&self.store, link.id).await?;
                    self.clear_if_failing(&mut failing, &link.repo).await?;
                }
                Ok(FetchOutcome::Ambiguous | FetchOutcome::Unavailable(_)) => {}
                Err(e) => {
                    let wait = match e {
                        GhError::RateLimited { retry_after_secs } => retry_after_secs,
                        _ => 0,
                    };
                    tracing::warn!(repo = %link.repo, "GitHub link refresh failed: {e}");
                    sync::record_failure(&self.store, &link.repo, &e.to_string(), wait, now)
                        .await?;
                    backing_off.insert(link.repo.clone(), true);
                }
            }
        }
        Ok(())
    }

    /// A repo that is only touched by link refreshes (commit links) never gets a successful poll to reset it.
    async fn clear_if_failing(
        &self,
        failing: &mut std::collections::HashSet<String>,
        repo: &str,
    ) -> Result<(), Error> {
        if failing.remove(repo) {
            sync::clear_failures(&self.store, repo).await?;
        }
        Ok(())
    }
}

/// Starts the polling loop, unless GitHub is off (no token).
pub fn spawn_worker(syncer: Arc<Syncer>, every: Duration) {
    if !syncer.client.enabled() {
        tracing::info!("GitHub sync is off: no token configured");
        return;
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let r = syncer.run_cycle(Timestamp::now()).await;
            if !r.failed.is_empty() {
                tracing::warn!(
                    "GitHub sync: {} of {} repos failed",
                    r.failed.len(),
                    r.repos
                );
            }
        }
    });
}
