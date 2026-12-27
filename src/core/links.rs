use std::future::Future;

use rusqlite::Connection;
use serde::Serialize;

use crate::core::events::Diff;
use crate::core::projects::validate_repo;
use crate::core::store::links::{self as db, LinkRow, Mirror};
use crate::core::store::{self, Store, Tx};
use crate::core::tasks::find_task;
use crate::core::types::TaskKey;
use crate::core::{Ctx, Error};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    Issue,
    Pr,
    Commit,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkKind::Issue => "issue",
            LinkKind::Pr => "pr",
            LinkKind::Commit => "commit",
        }
    }

    pub fn parse(s: &str) -> Result<LinkKind, Error> {
        match s {
            "issue" => Ok(LinkKind::Issue),
            "pr" => Ok(LinkKind::Pr),
            "commit" => Ok(LinkKind::Commit),
            _ => Err(Error::Validation(format!(
                "kind must be issue, pr or commit, not {s:?}"
            ))),
        }
    }
}

/// How a link was made; sync never changes or removes `Manual` links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Manual,
    PrBody,
    Trailer,
    Branch,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Manual => "manual",
            Source::PrBody => "pr_body",
            Source::Trailer => "trailer",
            Source::Branch => "branch",
        }
    }

    fn parse(s: &str) -> Source {
        match s {
            "pr_body" => Source::PrBody,
            "trailer" => Source::Trailer,
            "branch" => Source::Branch,
            _ => Source::Manual,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Link {
    pub id: i64,
    pub kind: LinkKind,
    pub repo: String,
    pub external_id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub synced_at: Option<String>,
    pub source: Source,
}

/// An item as GitHub reports it. `external_id` is the number, or the full lowercase SHA for commits.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub external_id: String,
    pub title: String,
    pub state: Option<String>,
    pub url: String,
    pub is_pr: bool,
    pub etag: Option<String>,
}

#[derive(Debug, Clone)]
pub enum FetchOutcome {
    Found(Fetched),
    NotFound,
    /// An abbreviated SHA that matches several commits.
    Ambiguous,
    /// GitHub could not be asked (off, unreachable, rate limited); the reason is shown to the caller.
    Unavailable(String),
}

/// GitHub lookups, implemented over HTTP by `github::Client` and by fakes in tests.
pub trait GithubFetch: Send + Sync {
    fn fetch(
        &self,
        repo: &str,
        kind: LinkKind,
        reference: &str,
    ) -> impl Future<Output = FetchOutcome> + Send;
}

#[derive(Debug, Clone)]
pub struct LinkRequest {
    pub task: TaskKey,
    pub kind: LinkKind,
    pub reference: String,
    pub repo: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkResult {
    pub link: Link,
    pub synced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub(crate) fn to_link(r: LinkRow) -> Result<Link, Error> {
    Ok(Link {
        id: r.id,
        kind: LinkKind::parse(&r.kind)?,
        repo: r.repo,
        external_id: r.external_id,
        url: r.url,
        title: r.title,
        state: r.state,
        synced_at: r.synced_at,
        source: Source::parse(&r.source),
    })
}

pub(crate) fn task_links(conn: &Connection, task_id: i64) -> Result<Vec<Link>, Error> {
    db::by_task(conn, task_id)?
        .into_iter()
        .filter(|r| r.kind != "url")
        .map(to_link)
        .collect()
}

/// Validates the reference's form and normalizes it: issue/PR numbers, lowercase hex for commits.
fn normalize_ref(kind: LinkKind, r: &str) -> Result<String, Error> {
    match kind {
        LinkKind::Issue | LinkKind::Pr => match r.parse::<u64>() {
            Ok(n) if n > 0 => Ok(n.to_string()),
            _ => Err(Error::Validation(format!(
                "ref for an {} must be its number, not {r:?}",
                kind.as_str()
            ))),
        },
        LinkKind::Commit => {
            if (7..=64).contains(&r.len()) && r.chars().all(|c| c.is_ascii_hexdigit()) {
                Ok(r.to_ascii_lowercase())
            } else {
                Err(Error::Validation(format!(
                    "ref for a commit must be 7 to 64 hex characters, not {r:?}"
                )))
            }
        }
    }
}

/// SHA-1 (40) or SHA-256 (64). In a SHA-256 repo 40 characters are only an abbreviation, which
/// cannot be told apart without GitHub; `sync::refresh_link` corrects such a link later.
pub(crate) fn is_full_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// Links a task to a GitHub item, fetching its title and state first (spec 9). Idempotent.
pub async fn link_github(
    store: &Store,
    gh: &impl GithubFetch,
    ctx: &Ctx,
    req: LinkRequest,
) -> Result<LinkResult, Error> {
    let task = req.task.clone();
    let default_repo = store
        .read(move |c| {
            find_task(c, &task)?;
            Ok(store::projects::get_by_key(c, task.project.as_str())?.and_then(|p| p.default_repo))
        })
        .await?;
    let repo = req.repo.or(default_repo).ok_or_else(|| {
        Error::Validation(format!(
            "no repo given and project {} has no default_repo; pass repo as owner/repo",
            req.task.project
        ))
    })?;
    let repo = validate_repo(&repo)?;
    let reference = normalize_ref(req.kind, &req.reference)?;
    let (external_id, fetched, reason) = match gh.fetch(&repo, req.kind, &reference).await {
        FetchOutcome::Found(f) => {
            if req.kind == LinkKind::Issue && f.is_pr {
                return Err(Error::Validation(format!(
                    "#{reference} in {repo} is a pull request; link it with kind pr"
                )));
            }
            let id = match req.kind {
                LinkKind::Commit => f.external_id.to_ascii_lowercase(),
                _ => reference.clone(),
            };
            if req.kind == LinkKind::Commit && !is_full_sha(&id) {
                return Err(Error::Internal(format!(
                    "GitHub returned a bad SHA for {reference}"
                )));
            }
            (id, Some(f), None)
        }
        FetchOutcome::NotFound => {
            return Err(Error::NotFound(format!(
                "GitHub has no {} {reference} in {repo}",
                req.kind.as_str()
            )));
        }
        FetchOutcome::Ambiguous => {
            return Err(Error::Validation(format!(
                "the abbreviated SHA {reference} matches several commits; pass more characters"
            )));
        }
        FetchOutcome::Unavailable(why) => {
            if req.kind == LinkKind::Commit && !is_full_sha(&reference) {
                return Err(Error::Validation(format!(
                    "cannot resolve the abbreviated SHA {reference} now ({why}); pass the full 40- or 64-character SHA or retry later"
                )));
            }
            (reference.clone(), None, Some(why))
        }
    };
    let task = req.task;
    let kind = req.kind;
    let link = store
        .write(ctx, move |tx| {
            let task_id = find_task(tx.conn(), &task)?.id;
            upsert_manual(
                tx,
                &task,
                task_id,
                kind,
                &repo,
                &external_id,
                fetched.as_ref(),
            )
        })
        .await?;
    Ok(LinkResult {
        synced: reason.is_none(),
        link,
        reason,
    })
}

fn upsert_manual(
    tx: &mut Tx,
    task: &TaskKey,
    task_id: i64,
    kind: LinkKind,
    repo: &str,
    external_id: &str,
    fetched: Option<&Fetched>,
) -> Result<Link, Error> {
    let existing = db::find(tx.conn(), task_id, kind.as_str(), repo, external_id)?;
    let mut diff = Diff::default();
    let id = match &existing {
        Some(row) => {
            diff.field("source", row.source.as_str(), "manual");
            diff.field("dismissed_at", &row.dismissed_at, &None);
            if !diff.is_empty() {
                db::make_manual(tx.conn(), row.id)?;
            }
            row.id
        }
        None => {
            let id = db::insert(
                tx.conn(),
                task_id,
                kind.as_str(),
                repo,
                external_id,
                "manual",
            )?;
            diff.field("task", &None, &Some(task.to_string()));
            diff.field("kind", &None, &Some(kind.as_str()));
            diff.field("repo", &None, &Some(repo));
            diff.field("external_id", &None, &Some(external_id));
            diff.field("source", &None, &Some("manual"));
            id
        }
    };
    if let Some(f) = fetched {
        if let Some(row) = &existing {
            diff.field(
                "external_title",
                &row.title.as_deref(),
                &Some(f.title.as_str()),
            );
            diff.field("external_state", &row.state.as_deref(), &f.state.as_deref());
        }
        let m = Mirror {
            url: &f.url,
            title: &f.title,
            state: f.state.as_deref(),
            etag: f.etag.as_deref(),
        };
        db::set_mirror(tx.conn(), id, &m)?;
    }
    if !diff.is_empty() {
        let action = if existing.is_some() {
            "update"
        } else {
            "create"
        };
        tx.event("link", id, action, Some(&diff), None)?;
    }
    let row = db::get(tx.conn(), id)?.ok_or_else(|| Error::Internal("link vanished".into()))?;
    to_link(row)
}

pub(crate) fn delete_manual(tx: &mut Tx, row: &db::LinkRow) -> Result<(), Error> {
    let mut diff = Diff::default();
    diff.field("kind", &Some(row.kind.as_str()), &None);
    diff.field("repo", &Some(row.repo.as_str()), &None);
    diff.field("external_id", &Some(row.external_id.as_str()), &None);
    diff.field("source", &Some("manual"), &None);
    db::delete(tx.conn(), row.id)?;
    tx.event("link", row.id, "delete", Some(&diff), None)?;
    Ok(())
}

/// Removes a link: manual links are deleted, auto links are dismissed so sync never recreates them.
pub async fn remove_link(store: &Store, ctx: &Ctx, link_id: i64) -> Result<(), Error> {
    store
        .write(ctx, move |tx| {
            let missing = || Error::NotFound(format!("link {link_id} not found"));
            let row = db::get(tx.conn(), link_id)?.ok_or_else(missing)?;
            if row.dismissed_at.is_some() {
                return Err(missing());
            }
            if row.source == "manual" {
                delete_manual(tx, &row)?;
            } else {
                let mut diff = Diff::default();
                let at = db::dismiss(tx.conn(), link_id)?;
                diff.field("dismissed_at", &None, &Some(at));
                tx.event("link", link_id, "dismiss", Some(&diff), None)?;
            }
            Ok(())
        })
        .await
}
