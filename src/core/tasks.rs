use jiff::civil::Date;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::core::events::Diff;
use crate::core::store::tasks::{InsertTask, TaskRow};
use crate::core::store::{self, Store, Tx};
use crate::core::types::{ProjectKey, Status, TaskKey, parse_date};
use crate::core::{Ctx, Error};

const MAX_TITLE_CHARS: usize = 300;
const MAX_BODY_BYTES: usize = 512 * 1024;
const MAX_LABEL_CHARS: usize = 50;
const MAX_COMMENTS_LIMIT: u32 = 100;

/// `{done, total}` over a task's direct, non-archived, non-cancelled subtasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Task {
    pub key: String,
    pub revision: i64,
    pub project: String,
    pub parent: Option<String>,
    pub title: String,
    pub body: String,
    pub status: Status,
    pub priority: u8,
    pub sort_order: f64,
    pub is_milestone: bool,
    pub start_date: Option<Date>,
    pub due_date: Option<Date>,
    pub baseline_start: Option<Date>,
    pub baseline_end: Option<Date>,
    pub estimate_minutes: Option<i64>,
    pub actual_minutes: i64,
    pub labels: Vec<String>,
    pub subtask_progress: Option<Progress>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskBrief {
    pub key: String,
    pub title: String,
    pub status: Status,
    pub revision: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comment {
    pub id: i64,
    pub body: String,
    pub author: String,
    pub created_at: String,
}

/// A task with its direct subtasks and a page of comments, newest first.
#[derive(Debug, Clone, Serialize)]
pub struct TaskDetail {
    pub task: Task,
    pub subtasks: Vec<TaskBrief>,
    pub comments: Vec<Comment>,
}

#[derive(Debug, Clone)]
pub struct NewTask {
    pub project: ProjectKey,
    pub title: String,
    pub body: Option<String>,
    pub parent: Option<TaskKey>,
    pub status: Option<Status>,
    pub priority: Option<u8>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub estimate_minutes: Option<i64>,
    pub is_milestone: Option<bool>,
    pub labels: Vec<String>,
}

impl NewTask {
    pub fn new(project: ProjectKey, title: impl Into<String>) -> NewTask {
        NewTask {
            project,
            title: title.into(),
            body: None,
            parent: None,
            status: None,
            priority: None,
            start_date: None,
            due_date: None,
            estimate_minutes: None,
            is_milestone: None,
            labels: Vec::new(),
        }
    }
}

/// Creates a task with the next key in its project and records one `create` event.
pub async fn create_task(store: &Store, ctx: &Ctx, input: NewTask) -> Result<Task, Error> {
    validate_title(&input.title)?;
    validate_body("body", input.body.as_deref().unwrap_or_default())?;
    let priority = validate_priority(input.priority.unwrap_or(2))?;
    validate_estimate(input.estimate_minutes)?;
    let start = input
        .start_date
        .as_deref()
        .map(|s| parse_date("start_date", s))
        .transpose()?;
    let due = input
        .due_date
        .as_deref()
        .map(|s| parse_date("due_date", s))
        .transpose()?;
    check_date_order(start, due)?;
    let labels = normalize_labels(&input.labels)?;
    if let Some(parent) = &input.parent
        && parent.project != input.project
    {
        return Err(Error::Validation(format!(
            "parent {parent} must be in project {}",
            input.project
        )));
    }
    store
        .write(ctx, move |tx| {
            let id = insert_task(tx, &input, priority, start, due, &labels)?;
            let row = store::tasks::get_by_id(tx.conn(), id)?.ok_or_else(|| vanished(id))?;
            let task = load_task(tx.conn(), row)?;
            tx.event("task", id, "create", Some(&create_diff(&task)), None)?;
            Ok(task)
        })
        .await
}

fn insert_task(
    tx: &mut Tx,
    input: &NewTask,
    priority: u8,
    start: Option<Date>,
    due: Option<Date>,
    labels: &[String],
) -> Result<i64, Error> {
    let project =
        store::projects::get_by_key(tx.conn(), input.project.as_str())?.ok_or_else(|| {
            Error::NotFound(format!(
                "project {} not found; call list_projects to find keys",
                input.project
            ))
        })?;
    if project.status == crate::core::projects::ProjectStatus::Archived {
        return Err(Error::Validation(format!(
            "project {} is archived",
            project.key
        )));
    }
    let parent_id = match &input.parent {
        Some(k) => Some(live_parent(tx.conn(), k)?),
        None => None,
    };
    let seq = store::tasks::next_seq(tx.conn(), project.id)?;
    let sort_order = store::tasks::max_sort_order(tx.conn(), project.id)? + 1.0;
    let id = store::tasks::insert(
        tx.conn(),
        &InsertTask {
            project_id: project.id,
            seq,
            parent_id,
            title: &input.title,
            body: input.body.as_deref().unwrap_or_default(),
            status: input.status.unwrap_or(Status::Todo).as_str(),
            priority: i64::from(priority),
            sort_order,
            is_milestone: input.is_milestone.unwrap_or(false),
            start_date: start.map(|d| d.to_string()),
            due_date: due.map(|d| d.to_string()),
            estimate_minutes: input.estimate_minutes,
            created_by: tx.actor(),
        },
    )?;
    for name in labels {
        let (label_id, _) = store::labels::ensure(tx.conn(), name)?;
        store::labels::attach(tx.conn(), id, label_id)?;
    }
    Ok(id)
}

fn create_diff(t: &Task) -> Diff {
    let mut d = Diff::default();
    d.field("title", &None, &Some(&t.title));
    d.field("body", &None, &Some(&t.body).filter(|b| !b.is_empty()));
    d.field("status", &None, &Some(t.status));
    d.field("priority", &None, &Some(t.priority));
    d.field("parent", &None, &t.parent);
    d.field("start_date", &None, &t.start_date);
    d.field("due_date", &None, &t.due_date);
    d.field("estimate_minutes", &None, &t.estimate_minutes);
    d.field("is_milestone", &false, &t.is_milestone);
    d.field("revision", &None, &Some(t.revision));
    d.added_removed(
        "labels",
        t.labels.iter().map(|l| Value::from(l.as_str())).collect(),
        Vec::new(),
    );
    d
}

/// Gets a task in full with its subtasks and up to `comments_limit` comments older than `comments_before`.
pub async fn get_task(
    store: &Store,
    key: &TaskKey,
    comments_limit: u32,
    comments_before: Option<i64>,
) -> Result<TaskDetail, Error> {
    if comments_limit > MAX_COMMENTS_LIMIT {
        return Err(Error::Validation(format!(
            "comments_limit must be at most {MAX_COMMENTS_LIMIT}"
        )));
    }
    let key = key.clone();
    store
        .read(move |c| {
            let row = find_task(c, &key)?;
            let id = row.id;
            let subtasks = store::tasks::children(c, id)?
                .into_iter()
                .map(brief)
                .collect::<Result<_, _>>()?;
            let comments = store::comments::list(c, id, comments_limit, comments_before)?;
            Ok(TaskDetail {
                task: load_task(c, row)?,
                subtasks,
                comments,
            })
        })
        .await
}

/// Appends a comment. Comments do not change the task's revision.
pub async fn add_comment(
    store: &Store,
    ctx: &Ctx,
    key: &TaskKey,
    body: String,
) -> Result<Comment, Error> {
    if body.trim().is_empty() {
        return Err(Error::Validation("comment body must not be empty".into()));
    }
    validate_body("comment body", &body)?;
    let key = key.clone();
    store
        .write(ctx, move |tx| {
            let row = find_task(tx.conn(), &key)?;
            let comment = store::comments::insert(tx.conn(), row.id, &body, tx.actor())?;
            let mut d = Diff::default();
            d.field("task", &None, &Some(key.to_string()));
            tx.event("comment", comment.id, "create", Some(&d), None)?;
            Ok(comment)
        })
        .await
}

pub(crate) fn find_task(conn: &Connection, key: &TaskKey) -> Result<TaskRow, Error> {
    store::tasks::get_by_key(conn, key.project.as_str(), key.seq)?
        .ok_or_else(|| Error::NotFound(format!("{key} not found; call list_tasks to find keys")))
}

/// Returns the id of `key` if it exists and is not archived; parents must be live.
pub(crate) fn live_parent(conn: &Connection, key: &TaskKey) -> Result<i64, Error> {
    let row = find_task(conn, key)?;
    if row.archived_at.is_some() {
        return Err(Error::Validation(format!("parent {key} is archived")));
    }
    Ok(row.id)
}

pub(crate) fn load_task(conn: &Connection, r: TaskRow) -> Result<Task, Error> {
    let labels = store::labels::for_task(conn, r.id)?;
    let (done, total) = store::tasks::progress(conn, r.id)?;
    Ok(Task {
        status: Status::parse(&r.status).map_err(|e| Error::Internal(e.to_string()))?,
        priority: u8::try_from(r.priority).map_err(|e| Error::Internal(e.to_string()))?,
        start_date: stored_date(r.start_date)?,
        due_date: stored_date(r.due_date)?,
        baseline_start: stored_date(r.baseline_start)?,
        baseline_end: stored_date(r.baseline_end)?,
        subtask_progress: (total > 0).then_some(Progress { done, total }),
        labels,
        key: r.key,
        revision: r.revision,
        project: r.project,
        parent: r.parent_key,
        title: r.title,
        body: r.body,
        sort_order: r.sort_order,
        is_milestone: r.is_milestone,
        estimate_minutes: r.estimate_minutes,
        actual_minutes: r.actual_minutes,
        created_by: r.created_by,
        created_at: r.created_at,
        updated_at: r.updated_at,
        completed_at: r.completed_at,
        archived_at: r.archived_at,
    })
}

pub(crate) fn brief(r: TaskRow) -> Result<TaskBrief, Error> {
    Ok(TaskBrief {
        status: Status::parse(&r.status).map_err(|e| Error::Internal(e.to_string()))?,
        key: r.key,
        title: r.title,
        revision: r.revision,
    })
}

pub(crate) fn vanished(id: i64) -> Error {
    Error::Internal(format!("task {id} vanished inside its own transaction"))
}

fn stored_date(s: Option<String>) -> Result<Option<Date>, Error> {
    s.map(|s| {
        s.parse::<Date>()
            .map_err(|e| Error::Internal(format!("stored date {s:?}: {e}")))
    })
    .transpose()
}

pub(crate) fn validate_title(title: &str) -> Result<(), Error> {
    if title.trim().is_empty() || title.chars().count() > MAX_TITLE_CHARS {
        return Err(Error::Validation(format!(
            "title must be 1 to {MAX_TITLE_CHARS} characters"
        )));
    }
    Ok(())
}

pub(crate) fn validate_body(field: &str, body: &str) -> Result<(), Error> {
    if body.len() > MAX_BODY_BYTES {
        return Err(Error::Validation(format!(
            "{field} must be at most {MAX_BODY_BYTES} bytes"
        )));
    }
    Ok(())
}

pub(crate) fn validate_priority(p: u8) -> Result<u8, Error> {
    if p > 4 {
        return Err(Error::Validation(
            "priority must be 0 (urgent) to 4 (lowest)".into(),
        ));
    }
    Ok(p)
}

pub(crate) fn validate_estimate(m: Option<i64>) -> Result<(), Error> {
    if m.is_some_and(|m| m < 0) {
        return Err(Error::Validation(
            "estimate_minutes must be 0 or more".into(),
        ));
    }
    Ok(())
}

pub(crate) fn check_date_order(start: Option<Date>, due: Option<Date>) -> Result<(), Error> {
    if let (Some(s), Some(d)) = (start, due)
        && s > d
    {
        return Err(Error::Validation(format!(
            "start_date {s} is after due_date {d}"
        )));
    }
    Ok(())
}

/// Trims, validates, and de-duplicates label names case-insensitively, keeping the first spelling.
pub(crate) fn normalize_labels(names: &[String]) -> Result<Vec<String>, Error> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_LABEL_CHARS {
            return Err(Error::Validation(format!(
                "label names must be 1 to {MAX_LABEL_CHARS} characters"
            )));
        }
        if !out.iter().any(|o| o.to_lowercase() == name.to_lowercase()) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}
