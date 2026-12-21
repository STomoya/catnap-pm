use serde::{Deserialize, Serialize};

use crate::core::events::Diff;
use crate::core::idempotency::{self, Idem, Replayable};
use crate::core::store::{self, Store, Tx};
use crate::core::types::ProjectKey;
use crate::core::{Ctx, Error};

const MAX_NAME_CHARS: usize = 200;
const MAX_DESCRIPTION_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    Active,
    Paused,
    Archived,
}

impl ProjectStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectStatus::Active => "active",
            ProjectStatus::Paused => "paused",
            ProjectStatus::Archived => "archived",
        }
    }

    pub fn parse(s: &str) -> Result<ProjectStatus, Error> {
        match s {
            "active" => Ok(ProjectStatus::Active),
            "paused" => Ok(ProjectStatus::Paused),
            "archived" => Ok(ProjectStatus::Archived),
            _ => Err(Error::Internal(format!("unknown project status {s:?}"))),
        }
    }
}

/// A project with its count of open (todo, doing, blocked; not archived) tasks.
#[derive(Debug, Clone, Serialize)]
pub struct Project {
    pub id: i64,
    pub key: String,
    pub name: String,
    pub description: String,
    pub status: ProjectStatus,
    pub default_repo: Option<String>,
    pub open_tasks: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct NewProject {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub default_repo: Option<String>,
}

/// Creates a project and records a `create` event.
pub async fn create_project(
    store: &Store,
    ctx: &Ctx,
    mut input: NewProject,
) -> Result<Project, Error> {
    let key = ProjectKey::parse(&input.key)?;
    validate_new(&mut input)?;
    store
        .write(ctx, move |tx| insert_project(tx, &key, input))
        .await
}

/// [`create_project`] guarded by an idempotency key.
pub async fn create_project_idem(
    store: &Store,
    ctx: &Ctx,
    mut input: NewProject,
    idem: Idem,
) -> Result<Replayable<Project>, Error> {
    let key = ProjectKey::parse(&input.key)?;
    validate_new(&mut input)?;
    store
        .write(ctx, move |tx| {
            idempotency::run(tx, &idem, |tx| insert_project(tx, &key, input))
        })
        .await
}

fn insert_project(tx: &mut Tx, key: &ProjectKey, input: NewProject) -> Result<Project, Error> {
    if store::projects::get_by_key(tx.conn(), key.as_str())?.is_some() {
        return Err(Error::Validation(format!(
            "project key {key} already exists"
        )));
    }
    let description = input.description.unwrap_or_default();
    let id = store::projects::insert(
        tx.conn(),
        key.as_str(),
        &input.name,
        &description,
        input.default_repo.as_deref(),
    )?;
    let mut diff = Diff::default();
    diff.field("key", &None, &Some(key.as_str()));
    diff.field("name", &None, &Some(input.name.as_str()));
    diff.field(
        "description",
        &None,
        &Some(description.as_str()).filter(|d| !d.is_empty()),
    );
    diff.field("default_repo", &None, &input.default_repo.as_deref());
    tx.event("project", id, "create", Some(&diff), None)?;
    store::projects::get_by_key(tx.conn(), key.as_str())?
        .ok_or_else(|| Error::Internal("project vanished after insert".into()))
}

/// Fields to change on a project; `None` leaves a field as it is, `default_repo: Some(None)` clears it.
#[derive(Debug, Clone, Default)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub default_repo: Option<Option<String>>,
}

/// Edits a project's name, description or default repo, recording an `update` event when something changed.
pub async fn update_project(
    store: &Store,
    ctx: &Ctx,
    key: &ProjectKey,
    patch: ProjectPatch,
) -> Result<Project, Error> {
    let key = key.clone();
    store
        .write(ctx, move |tx| {
            let cur = store::projects::get_by_key(tx.conn(), key.as_str())?.ok_or_else(|| {
                Error::NotFound(format!(
                    "project {key} not found; call list_projects to find keys"
                ))
            })?;
            let mut next = NewProject {
                key: cur.key.clone(),
                name: patch.name.unwrap_or_else(|| cur.name.clone()),
                description: Some(patch.description.unwrap_or_else(|| cur.description.clone())),
                default_repo: patch
                    .default_repo
                    .unwrap_or_else(|| cur.default_repo.clone()),
            };
            validate_new(&mut next)?;
            let description = next.description.unwrap_or_default();
            let mut diff = Diff::default();
            diff.field("name", &cur.name, &next.name);
            diff.field("description", &cur.description, &description);
            diff.field("default_repo", &cur.default_repo, &next.default_repo);
            if diff.is_empty() {
                return Ok(cur);
            }
            store::projects::update(
                tx.conn(),
                cur.id,
                &next.name,
                &description,
                next.default_repo.as_deref(),
            )?;
            tx.event("project", cur.id, "update", Some(&diff), None)?;
            store::projects::get_by_key(tx.conn(), key.as_str())?
                .ok_or_else(|| Error::Internal("project vanished after update".into()))
        })
        .await
}

/// Lists projects with the given status, ordered by key.
pub async fn list_projects(store: &Store, status: ProjectStatus) -> Result<Vec<Project>, Error> {
    store.read(move |c| store::projects::list(c, status)).await
}

/// Gets one project by key.
pub async fn get_project(store: &Store, key: &ProjectKey) -> Result<Project, Error> {
    let key = key.clone();
    store
        .read(move |c| {
            store::projects::get_by_key(c, key.as_str())?.ok_or_else(|| {
                Error::NotFound(format!(
                    "project {key} not found; call list_projects to find keys"
                ))
            })
        })
        .await
}

fn validate_new(p: &mut NewProject) -> Result<(), Error> {
    if p.name.trim().is_empty() || p.name.chars().count() > MAX_NAME_CHARS {
        return Err(Error::Validation(format!(
            "project name must be 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    if p.description
        .as_ref()
        .is_some_and(|d| d.len() > MAX_DESCRIPTION_BYTES)
    {
        return Err(Error::Validation(format!(
            "project description must be at most {MAX_DESCRIPTION_BYTES} bytes"
        )));
    }
    if let Some(repo) = &p.default_repo {
        p.default_repo = Some(validate_repo(repo)?);
    }
    Ok(())
}

/// Checks `owner/repo` form (two non-empty parts of `[A-Za-z0-9_.-]`, neither `.` nor `..`) and returns it lowercased,
/// because GitHub treats repo names case-insensitively and links are matched by exact text.
pub fn validate_repo(repo: &str) -> Result<String, Error> {
    // GitHub forbids `.` and `..` as names, and in a URL they would climb out of `/repos/`.
    let part_ok = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    match repo.split_once('/') {
        Some((owner, name)) if part_ok(owner) && part_ok(name) => Ok(repo.to_ascii_lowercase()),
        _ => Err(Error::Validation(format!(
            "invalid repo {repo:?}: use owner/repo"
        ))),
    }
}
