use std::collections::HashMap;

use jiff::civil::Date;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::core::deps::{self, DepSpec};
use crate::core::events::Diff;
use crate::core::idempotency::{self, Idem, Replayable};
use crate::core::store::tasks::{InsertTask, TaskRow};
use crate::core::store::{self, Store, Tx};
use crate::core::types::{ProjectKey, Status, TaskKey, now_utc, parse_date};
use crate::core::{Ctx, Error};
use crate::core::{ordering, shift};

pub use crate::core::task_list::{Sort, TaskFilter, TaskListItem, TaskPage, TaskQuery, list_tasks};

const MAX_TITLE_CHARS: usize = 300;
const MAX_BODY_BYTES: usize = 512 * 1024;
const MAX_LABEL_CHARS: usize = 50;
pub(crate) const MAX_NOTE_CHARS: usize = 500;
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
    /// Set only in create and update responses, so a write confirms its dependencies without a `get_task`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<deps::DepLink>>,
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
    pub dependencies: deps::Dependencies,
    pub links: Vec<crate::core::links::Link>,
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
    pub depends_on: Vec<DepSpec>,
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
            depends_on: Vec::new(),
        }
    }
}

/// Creates a task with the next key in its project and records one `create` event.
pub async fn create_task(store: &Store, ctx: &Ctx, input: NewTask) -> Result<Task, Error> {
    let v = ValidNewTask::new(input)?;
    store.write(ctx, move |tx| create_in_tx(tx, &v)).await
}

/// [`create_task`] guarded by an idempotency key.
pub async fn create_task_idem(
    store: &Store,
    ctx: &Ctx,
    input: NewTask,
    idem: Idem,
) -> Result<Replayable<Task>, Error> {
    let v = ValidNewTask::new(input)?;
    store
        .write(ctx, move |tx| {
            idempotency::run(tx, &idem, |tx| create_in_tx(tx, &v))
        })
        .await
}

struct ValidNewTask {
    input: NewTask,
    priority: u8,
    start: Option<Date>,
    due: Option<Date>,
    labels: Vec<String>,
}

impl ValidNewTask {
    fn new(input: NewTask) -> Result<ValidNewTask, Error> {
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
        deps::validate_specs(&input.depends_on, &[])?;
        if let Some(parent) = &input.parent
            && parent.project != input.project
        {
            return Err(Error::Validation(format!(
                "parent {parent} must be in project {}",
                input.project
            )));
        }
        Ok(ValidNewTask {
            input,
            priority,
            start,
            due,
            labels,
        })
    }
}

fn create_in_tx(tx: &mut Tx, v: &ValidNewTask) -> Result<Task, Error> {
    let id = insert_task(tx, &v.input, v.priority, v.start, v.due, &v.labels)?;
    let row = store::tasks::get_by_id(tx.conn(), id)?.ok_or_else(|| vanished(id))?;
    let task = load_task(tx.conn(), row)?;
    let key = TaskKey::parse(&task.key)?;
    let parent_id = store::tasks::get_by_id(tx.conn(), id)?
        .ok_or_else(|| vanished(id))?
        .parent_id;
    let (added, _) = deps::apply(tx.conn(), &key, id, parent_id, &v.input.depends_on, &[])?;
    let mut diff = create_diff(&task);
    diff.added_removed("dependencies", added, Vec::new());
    tx.event("task", id, "create", Some(&diff), None)?;
    with_deps(tx.conn(), id, task)
}

fn with_deps(conn: &Connection, id: i64, mut task: Task) -> Result<Task, Error> {
    task.depends_on = Some(deps::dependencies(conn, id)?.depends_on);
    Ok(task)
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
    let status = input.status.unwrap_or(Status::Todo);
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
            status: status.as_str(),
            // The schema trigger only sets completed_at on a status change, not on insert.
            completed_at: (status == Status::Done).then(now_utc),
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
                dependencies: deps::dependencies(c, id)?,
                links: crate::core::links::task_links(c, id)?,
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
    validate_comment(&body)?;
    let key = key.clone();
    store
        .write(ctx, move |tx| comment_in_tx(tx, &key, &body))
        .await
}

/// [`add_comment`] guarded by an idempotency key.
pub async fn add_comment_idem(
    store: &Store,
    ctx: &Ctx,
    key: &TaskKey,
    body: String,
    idem: Idem,
) -> Result<Replayable<Comment>, Error> {
    validate_comment(&body)?;
    let key = key.clone();
    store
        .write(ctx, move |tx| {
            idempotency::run(tx, &idem, |tx| comment_in_tx(tx, &key, &body))
        })
        .await
}

fn validate_comment(body: &str) -> Result<(), Error> {
    if body.trim().is_empty() {
        return Err(Error::Validation("comment body must not be empty".into()));
    }
    validate_body("comment body", body)
}

fn comment_in_tx(tx: &mut Tx, key: &TaskKey, body: &str) -> Result<Comment, Error> {
    let row = find_task(tx.conn(), key)?;
    let comment = store::comments::insert(tx.conn(), row.id, body, tx.actor())?;
    let mut d = Diff::default();
    d.field("task", &None, &Some(key.to_string()));
    tx.event("comment", comment.id, "create", Some(&d), None)?;
    Ok(comment)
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
        depends_on: None,
        estimate_minutes: r.estimate_minutes,
        actual_minutes: r.actual_minutes,
        created_by: r.created_by,
        created_at: r.created_at,
        updated_at: r.updated_at,
        completed_at: r.completed_at,
        archived_at: r.archived_at,
    })
}

impl From<&Task> for TaskBrief {
    fn from(t: &Task) -> TaskBrief {
        TaskBrief {
            key: t.key.clone(),
            title: t.title.clone(),
            status: t.status,
            revision: t.revision,
        }
    }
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

#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub expected_revision: Option<i64>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<u8>,
    pub parent: Option<Option<TaskKey>>,
    pub start_date: Option<Option<String>>,
    pub due_date: Option<Option<String>>,
    /// Snapshot dates the Gantt draws behind each bar; set by `set_baseline`, not exposed over MCP.
    pub baseline_start: Option<Option<String>>,
    pub baseline_end: Option<Option<String>>,
    pub estimate_minutes: Option<Option<i64>>,
    pub add_actual_minutes: Option<i64>,
    pub is_milestone: Option<bool>,
    pub archived: Option<bool>,
    /// Board position; set by `reorder_task`, which computes it from the neighbours.
    pub sort_order: Option<f64>,
    pub labels_add: Vec<String>,
    pub labels_remove: Vec<String>,
    pub depends_on_add: Vec<DepSpec>,
    pub depends_on_remove: Vec<TaskKey>,
    /// Push dependents later when this update moves the task's dates later (spec 5.3).
    pub shift_dependents: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskWrite {
    pub task: Task,
    pub changed: Vec<TaskBrief>,
}

/// A Gantt drag: the bar's new first and last day.
#[derive(Debug, Clone)]
pub struct Reschedule {
    pub revision: i64,
    pub start: String,
    pub end: String,
    pub shift: bool,
}

/// A Gantt drag: moves only the dates the task already has (start from `start`, due from `end`).
pub async fn reschedule(
    store: &Store,
    ctx: &Ctx,
    key: &TaskKey,
    r: Reschedule,
) -> Result<TaskWrite, Error> {
    let (start, end) = (parse_date("start", &r.start)?, parse_date("end", &r.end)?);
    if start > end {
        return Err(Error::Validation("start must not be after end".into()));
    }
    let key = key.clone();
    store
        .write(ctx, move |tx| {
            let row = find_task(tx.conn(), &key)?;
            if row.start_date.is_none() && row.due_date.is_none() {
                return Err(Error::Validation(format!("task {key} has no dates")));
            }
            let patch = TaskPatch {
                expected_revision: Some(r.revision),
                start_date: row.start_date.is_some().then(|| Some(start.to_string())),
                due_date: row.due_date.is_some().then(|| Some(end.to_string())),
                shift_dependents: r.shift,
                ..TaskPatch::default()
            };
            apply_update(tx, &key, ValidPatch::new(patch)?)
        })
        .await
}

/// Copies each open, dated task's dates into its baseline (or clears every baseline) in one transaction.
pub async fn set_baseline(
    store: &Store,
    ctx: &Ctx,
    project: &ProjectKey,
    clear: bool,
) -> Result<Vec<TaskBrief>, Error> {
    let project = project.clone();
    store
        .write(ctx, move |tx| {
            let p = store::projects::get_by_key(tx.conn(), project.as_str())?
                .ok_or_else(|| Error::NotFound(format!("project {project} not found")))?;
            let mut changed = Vec::new();
            for row in store::tasks::project_rows(tx.conn(), p.id)? {
                let Some((start, end)) = baseline_target(&row, clear)? else {
                    continue;
                };
                if (&row.baseline_start, &row.baseline_end) == (&start, &end) {
                    continue;
                }
                let patch = TaskPatch {
                    expected_revision: Some(row.revision),
                    baseline_start: Some(start),
                    baseline_end: Some(end),
                    ..TaskPatch::default()
                };
                let key = TaskKey::parse(&row.key)?;
                let w = apply_update(tx, &key, ValidPatch::new(patch)?)?;
                changed.push(TaskBrief::from(&w.task));
            }
            Ok(changed)
        })
        .await
}

type Baseline = (Option<String>, Option<String>);

fn baseline_target(row: &TaskRow, clear: bool) -> Result<Option<Baseline>, Error> {
    if clear {
        return Ok(Some((None, None)));
    }
    let status = Status::parse(&row.status).map_err(|e| Error::Internal(e.to_string()))?;
    let open = matches!(status, Status::Todo | Status::Doing | Status::Blocked);
    let dated = row.start_date.is_some() || row.due_date.is_some();
    Ok((open && dated).then(|| (row.start_date.clone(), row.due_date.clone())))
}

/// Applies a patch with an optional revision check, cascading archive state to subtasks.
pub async fn update_task(
    store: &Store,
    ctx: &Ctx,
    key: &TaskKey,
    patch: TaskPatch,
) -> Result<TaskWrite, Error> {
    let patch = ValidPatch::new(patch)?;
    let key = key.clone();
    store
        .write(ctx, move |tx| apply_update(tx, &key, patch))
        .await
}

pub(crate) struct ValidPatch {
    raw: TaskPatch,
    /// False for undo, whose transaction already holds an inverse for every cascaded subtask.
    cascade: bool,
    start_date: Option<Option<Date>>,
    due_date: Option<Option<Date>>,
    baseline_start: Option<Option<Date>>,
    baseline_end: Option<Option<Date>>,
    labels_add: Vec<String>,
    labels_remove: Vec<String>,
}

impl ValidPatch {
    fn new(raw: TaskPatch) -> Result<ValidPatch, Error> {
        if let Some(t) = &raw.title {
            validate_title(t)?;
        }
        validate_body("body", raw.body.as_deref().unwrap_or_default())?;
        if raw
            .note
            .as_ref()
            .is_some_and(|n| n.chars().count() > MAX_NOTE_CHARS)
        {
            return Err(Error::Validation(format!(
                "note must be at most {MAX_NOTE_CHARS} characters"
            )));
        }
        raw.priority.map(validate_priority).transpose()?;
        if raw.sort_order.is_some_and(|o| !o.is_finite()) {
            return Err(Error::Validation(
                "sort_order must be a finite number".into(),
            ));
        }
        validate_estimate(raw.estimate_minutes.flatten())?;
        validate_time_log(&raw)?;
        deps::validate_specs(&raw.depends_on_add, &raw.depends_on_remove)?;
        let labels_add = normalize_labels(&raw.labels_add)?;
        let labels_remove = normalize_labels(&raw.labels_remove)?;
        if let Some(l) = labels_add.iter().find(|a| {
            labels_remove
                .iter()
                .any(|r| r.to_lowercase() == a.to_lowercase())
        }) {
            return Err(Error::Validation(format!(
                "label {l:?} is in both labels_add and labels_remove"
            )));
        }
        Ok(ValidPatch {
            cascade: true,
            start_date: patch_date("start_date", &raw.start_date)?,
            due_date: patch_date("due_date", &raw.due_date)?,
            baseline_start: patch_date("baseline_start", &raw.baseline_start)?,
            baseline_end: patch_date("baseline_end", &raw.baseline_end)?,
            labels_add,
            labels_remove,
            raw,
        })
    }
}

impl ValidPatch {
    /// An undo patch: may subtract logged time, and never cascades archive state.
    pub(crate) fn for_undo(mut raw: TaskPatch) -> Result<ValidPatch, Error> {
        let minutes = raw.add_actual_minutes.take();
        let mut v = ValidPatch::new(raw)?;
        v.raw.add_actual_minutes = minutes;
        v.cascade = false;
        Ok(v)
    }
}

fn validate_time_log(p: &TaskPatch) -> Result<(), Error> {
    let Some(minutes) = p.add_actual_minutes else {
        return Ok(());
    };
    if minutes < 1 {
        return Err(Error::Validation(
            "add_actual_minutes must be at least 1".into(),
        ));
    }
    if p.expected_revision.is_none() {
        return Err(Error::Validation(
            "add_actual_minutes requires expected_revision, so a retried call cannot log the time twice".into(),
        ));
    }
    Ok(())
}

fn patch_date(field: &str, v: &Option<Option<String>>) -> Result<Option<Option<Date>>, Error> {
    v.as_ref()
        .map(|d| d.as_deref().map(|s| parse_date(field, s)).transpose())
        .transpose()
}

/// The task columns an update can change, compared old against new to build the event diff.
#[derive(Clone, PartialEq)]
struct Fields {
    title: String,
    body: String,
    status: Status,
    priority: u8,
    parent_id: Option<i64>,
    parent: Option<String>,
    start_date: Option<Date>,
    due_date: Option<Date>,
    baseline_start: Option<Date>,
    baseline_end: Option<Date>,
    estimate_minutes: Option<i64>,
    actual_minutes: i64,
    is_milestone: bool,
    archived_at: Option<String>,
    sort_order: f64,
}

impl Fields {
    fn of(t: &Task, parent_id: Option<i64>) -> Fields {
        Fields {
            title: t.title.clone(),
            body: t.body.clone(),
            status: t.status,
            priority: t.priority,
            parent_id,
            parent: t.parent.clone(),
            start_date: t.start_date,
            due_date: t.due_date,
            baseline_start: t.baseline_start,
            baseline_end: t.baseline_end,
            estimate_minutes: t.estimate_minutes,
            actual_minutes: t.actual_minutes,
            is_milestone: t.is_milestone,
            archived_at: t.archived_at.clone(),
            sort_order: t.sort_order,
        }
    }

    fn diff_into(&self, new: &Fields, d: &mut Diff) {
        d.field("title", &self.title, &new.title);
        d.field("body", &self.body, &new.body);
        d.field("status", &self.status, &new.status);
        d.field("priority", &self.priority, &new.priority);
        d.field("parent", &self.parent, &new.parent);
        d.field("start_date", &self.start_date, &new.start_date);
        d.field("due_date", &self.due_date, &new.due_date);
        d.field("baseline_start", &self.baseline_start, &new.baseline_start);
        d.field("baseline_end", &self.baseline_end, &new.baseline_end);
        d.field(
            "estimate_minutes",
            &self.estimate_minutes,
            &new.estimate_minutes,
        );
        d.field("actual_minutes", &self.actual_minutes, &new.actual_minutes);
        d.field("is_milestone", &self.is_milestone, &new.is_milestone);
        d.field("archived_at", &self.archived_at, &new.archived_at);
        d.field("sort_order", &self.sort_order, &new.sort_order);
    }
}

pub(crate) fn apply_update(tx: &mut Tx, key: &TaskKey, p: ValidPatch) -> Result<TaskWrite, Error> {
    let row = find_task(tx.conn(), key)?;
    if p.raw.expected_revision.is_some_and(|r| r != row.revision) {
        return Err(conflict(tx.conn(), row));
    }
    let (id, revision, parent_id) = (row.id, row.revision, row.parent_id);
    let old_task = load_task(tx.conn(), row)?;
    let old = Fields::of(&old_task, parent_id);
    let new = merge(tx.conn(), key, id, &old, &p)?;
    let (added, removed) = apply_labels(tx.conn(), id, &p)?;
    let (deps_added, deps_removed) = deps::apply(
        tx.conn(),
        key,
        id,
        new.parent_id,
        &p.raw.depends_on_add,
        &p.raw.depends_on_remove,
    )?;
    if let Some(pid) = new.parent_id.filter(|pid| Some(*pid) != old.parent_id) {
        deps::check_reparent(tx.conn(), key, id, pid)?;
    }
    let mut diff = Diff::default();
    old.diff_into(&new, &mut diff);
    diff.added_removed("labels", added, removed);
    diff.added_removed("dependencies", deps_added, deps_removed);
    if diff.is_empty() {
        return Ok(TaskWrite {
            task: with_deps(tx.conn(), id, old_task)?,
            changed: Vec::new(),
        });
    }
    diff.field("revision", &revision, &(revision + 1));
    persist(tx.conn(), id, revision, &new)?;
    let action = event_action(&old, &new, &diff);
    tx.event("task", id, action, Some(&diff), p.raw.note.as_deref())?;
    let mut changed = if p.cascade {
        cascade_archive(
            tx,
            id,
            &old.archived_at,
            &new.archived_at,
            p.raw.note.as_deref(),
        )?
    } else {
        Vec::new()
    };
    if p.raw.shift_dependents && moved_later(&old, &new) {
        for s in shift_dependents(tx, id, &new, p.raw.note.as_deref())? {
            changed.retain(|c| c.key != s.key);
            changed.push(s);
        }
    }
    let task = load_task(
        tx.conn(),
        store::tasks::get_by_id(tx.conn(), id)?.ok_or_else(|| vanished(id))?,
    )?;
    let task = with_deps(tx.conn(), id, task)?;
    Ok(TaskWrite { task, changed })
}

fn merge(
    conn: &Connection,
    key: &TaskKey,
    id: i64,
    old: &Fields,
    p: &ValidPatch,
) -> Result<Fields, Error> {
    let r = &p.raw;
    let mut new = old.clone();
    if let Some(v) = &r.title {
        new.title = v.clone();
    }
    if let Some(v) = &r.body {
        new.body = v.clone();
    }
    new.status = r.status.unwrap_or(old.status);
    new.sort_order = r.sort_order.unwrap_or(old.sort_order);
    new.priority = r.priority.unwrap_or(old.priority);
    new.start_date = p.start_date.unwrap_or(old.start_date);
    new.due_date = p.due_date.unwrap_or(old.due_date);
    new.baseline_start = p.baseline_start.unwrap_or(old.baseline_start);
    new.baseline_end = p.baseline_end.unwrap_or(old.baseline_end);
    new.estimate_minutes = r.estimate_minutes.unwrap_or(old.estimate_minutes);
    new.actual_minutes = old
        .actual_minutes
        .checked_add(r.add_actual_minutes.unwrap_or(0))
        .ok_or_else(|| Error::Validation("add_actual_minutes makes the total too large".into()))?;
    new.is_milestone = r.is_milestone.unwrap_or(old.is_milestone);
    check_date_order(new.start_date, new.due_date)?;
    check_date_order(new.baseline_start, new.baseline_end)?;
    if let Some(parent) = &r.parent {
        (new.parent_id, new.parent) = merge_parent(conn, key, id, parent.as_ref())?;
    }
    match r.archived {
        Some(true) if old.archived_at.is_none() => new.archived_at = Some(now_utc()),
        Some(false) if old.archived_at.is_some() => {
            check_parent_live(conn, key, new.parent_id)?;
            new.archived_at = None;
        }
        _ => {}
    }
    Ok(new)
}

fn merge_parent(
    conn: &Connection,
    key: &TaskKey,
    id: i64,
    parent: Option<&TaskKey>,
) -> Result<(Option<i64>, Option<String>), Error> {
    let Some(parent) = parent else {
        return Ok((None, None));
    };
    if parent.project != key.project {
        return Err(Error::Validation(format!(
            "parent {parent} must be in project {}",
            key.project
        )));
    }
    let pid = live_parent(conn, parent)?;
    if pid == id || store::tasks::descendant_ids(conn, id)?.contains(&pid) {
        return Err(Error::Validation(format!(
            "{parent} cannot be the parent of {key}: it is {key} itself or one of its subtasks"
        )));
    }
    Ok((Some(pid), Some(parent.to_string())))
}

fn check_parent_live(
    conn: &Connection,
    key: &TaskKey,
    parent_id: Option<i64>,
) -> Result<(), Error> {
    let Some(pid) = parent_id else {
        return Ok(());
    };
    let parent = store::tasks::get_by_id(conn, pid)?.ok_or_else(|| vanished(pid))?;
    if parent.archived_at.is_some() {
        return Err(Error::Validation(format!(
            "cannot unarchive {key}: its parent {} is archived",
            parent.key
        )));
    }
    Ok(())
}

/// Returns the labels actually added and removed, by their stored names.
fn apply_labels(
    conn: &Connection,
    id: i64,
    p: &ValidPatch,
) -> Result<(Vec<Value>, Vec<Value>), Error> {
    let mut added = Vec::new();
    for name in &p.labels_add {
        let (label_id, stored) = store::labels::ensure(conn, name)?;
        if store::labels::attach(conn, id, label_id)? {
            added.push(Value::from(stored));
        }
    }
    let mut removed = Vec::new();
    for name in &p.labels_remove {
        if let Some((label_id, stored)) = store::labels::find(conn, name)?
            && store::labels::detach(conn, id, label_id)?
        {
            removed.push(Value::from(stored));
        }
    }
    Ok((added, removed))
}

fn persist(conn: &Connection, id: i64, revision: i64, f: &Fields) -> Result<(), Error> {
    let updated = store::tasks::update(
        conn,
        id,
        revision,
        &store::tasks::UpdateTask {
            title: &f.title,
            body: &f.body,
            status: f.status.as_str(),
            priority: i64::from(f.priority),
            parent_id: f.parent_id,
            start_date: f.start_date.map(|d| d.to_string()),
            due_date: f.due_date.map(|d| d.to_string()),
            baseline_start: f.baseline_start.map(|d| d.to_string()),
            baseline_end: f.baseline_end.map(|d| d.to_string()),
            estimate_minutes: f.estimate_minutes,
            actual_minutes: f.actual_minutes,
            is_milestone: f.is_milestone,
            archived_at: f.archived_at.as_deref(),
            sort_order: f.sort_order,
        },
    )?;
    if !updated {
        return Err(Error::Internal(format!(
            "task {id} changed inside its own transaction"
        )));
    }
    Ok(())
}

fn event_action(old: &Fields, new: &Fields, diff: &Diff) -> &'static str {
    let mut unarchived_view = new.clone();
    unarchived_view.archived_at = old.archived_at.clone();
    let only_archive = unarchived_view == *old && !diff.has("labels") && !diff.has("dependencies");
    match (only_archive, &old.archived_at, &new.archived_at) {
        (true, None, Some(_)) => "archive",
        (true, Some(_), None) => "unarchive",
        _ => "update",
    }
}

/// Archives non-archived descendants with the same timestamp, or unarchives those archived with the task.
fn cascade_archive(
    tx: &mut Tx,
    id: i64,
    old: &Option<String>,
    new: &Option<String>,
    note: Option<&str>,
) -> Result<Vec<TaskBrief>, Error> {
    if old == new {
        return Ok(Vec::new());
    }
    let (from, action) = match new {
        Some(_) => (None, "archive"),
        None => (old.clone(), "unarchive"),
    };
    let mut changed = Vec::new();
    for did in store::tasks::descendant_ids(tx.conn(), id)? {
        let d = store::tasks::get_by_id(tx.conn(), did)?.ok_or_else(|| vanished(did))?;
        if d.archived_at != from {
            continue;
        }
        store::tasks::set_archived(tx.conn(), did, new.as_deref())?;
        let mut diff = Diff::default();
        diff.field("archived_at", &d.archived_at, new);
        diff.field("revision", &d.revision, &(d.revision + 1));
        tx.event("task", did, action, Some(&diff), note)?;
        changed.push(brief(
            store::tasks::get_by_id(tx.conn(), did)?.ok_or_else(|| vanished(did))?,
        )?);
    }
    Ok(changed)
}

/// A date that was set before and is later now (spec 5.3: only moves later shift).
fn moved_later(old: &Fields, new: &Fields) -> bool {
    let later = |a: Option<Date>, b: Option<Date>| matches!((a, b), (Some(a), Some(b)) if b > a);
    later(old.start_date, new.start_date) || later(old.due_date, new.due_date)
}

/// Applies the shift plan in this transaction, one `shift` event per moved task.
fn shift_dependents(
    tx: &mut Tx,
    root: i64,
    new: &Fields,
    note: Option<&str>,
) -> Result<Vec<TaskBrief>, Error> {
    let (tasks, edges) = shift::load(tx.conn(), root, (new.start_date, new.due_date))?;
    let mut changed = Vec::new();
    for s in shift::plan_shift(&tasks, &edges, root)? {
        let row = store::tasks::get_by_id(tx.conn(), s.id)?.ok_or_else(|| vanished(s.id))?;
        let (old_start, old_due) = (stored_date(row.start_date)?, stored_date(row.due_date)?);
        let fmt = |d: Option<Date>| d.map(|d| d.to_string());
        if !store::tasks::set_dates(tx.conn(), s.id, row.revision, fmt(s.start), fmt(s.due))? {
            return Err(Error::Internal(format!(
                "task {} changed inside its own transaction",
                s.id
            )));
        }
        let mut diff = Diff::default();
        diff.field("start_date", &old_start, &s.start);
        diff.field("due_date", &old_due, &s.due);
        diff.field("revision", &row.revision, &(row.revision + 1));
        tx.event("task", s.id, "shift", Some(&diff), note)?;
        changed.push(brief(
            store::tasks::get_by_id(tx.conn(), s.id)?.ok_or_else(|| vanished(s.id))?,
        )?);
    }
    Ok(changed)
}

fn conflict(conn: &Connection, row: TaskRow) -> Error {
    let key = row.key.clone();
    let current_revision = row.revision;
    let current = load_task(conn, row)
        .and_then(|t| serde_json::to_value(t).map_err(|e| Error::Internal(e.to_string())));
    match current {
        Ok(current) => Error::Conflict {
            message: format!(
                "{key} changed since you read it (now revision {current_revision}); re-read it and retry"
            ),
            current_revision,
            current,
        },
        Err(e) => e,
    }
}

/// A board move: the card lands between `after` (above) and `before` (below), optionally in another column.
#[derive(Debug, Clone, Default)]
pub struct Reorder {
    pub status: Option<Status>,
    pub after: Option<TaskKey>,
    pub before: Option<TaskKey>,
    pub expected_revision: Option<i64>,
}

/// Moves a task on the board in one transaction, renumbering the column when the gap runs out.
pub async fn reorder_task(
    store: &Store,
    ctx: &Ctx,
    key: &TaskKey,
    r: Reorder,
) -> Result<TaskWrite, Error> {
    let key = key.clone();
    store
        .write(ctx, move |tx| apply_reorder(tx, &key, &r))
        .await
}

fn apply_reorder(tx: &mut Tx, key: &TaskKey, r: &Reorder) -> Result<TaskWrite, Error> {
    let row = find_task(tx.conn(), key)?;
    if r.expected_revision.is_some_and(|v| v != row.revision) {
        return Err(conflict(tx.conn(), row));
    }
    let status = match r.status {
        Some(s) => s,
        None => Status::parse(&row.status)?,
    };
    let mut prev = neighbour(tx.conn(), key, status, r.after.as_ref())?;
    let mut next = neighbour(tx.conn(), key, status, r.before.as_ref())?;
    if ordering::needs_renumber(prev.map(|n| n.1), next.map(|n| n.1)) {
        let fresh = renumber(tx, &row.project, status, row.id)?;
        let at =
            |n: Option<(i64, f64)>| n.map(|(id, o)| (id, fresh.get(&id).copied().unwrap_or(o)));
        prev = at(prev);
        next = at(next);
    }
    let patch = TaskPatch {
        expected_revision: Some(row.revision),
        status: Some(status),
        sort_order: Some(ordering::midpoint(prev.map(|n| n.1), next.map(|n| n.1))),
        ..TaskPatch::default()
    };
    apply_update(tx, key, ValidPatch::new(patch)?)
}

/// `(id, sort_order)` of a neighbour, which must be another task in the same project.
/// A neighbour archived or moved out of the column since the page was drawn is ignored.
fn neighbour(
    conn: &Connection,
    moving: &TaskKey,
    status: Status,
    k: Option<&TaskKey>,
) -> Result<Option<(i64, f64)>, Error> {
    let Some(k) = k else { return Ok(None) };
    if k.project != moving.project {
        return Err(Error::Validation(format!("{k} is in another project")));
    }
    if k.seq == moving.seq {
        return Err(Error::Validation(
            "a task cannot be its own neighbour".into(),
        ));
    }
    let row = find_task(conn, k)?;
    if row.archived_at.is_some() || row.status != status.as_str() {
        return Ok(None);
    }
    Ok(Some((row.id, row.sort_order)))
}

/// Spreads a column out to 1.0, 2.0, … leaving the moving task alone; returns the new positions by id.
fn renumber(
    tx: &mut Tx,
    project: &str,
    status: Status,
    moving: i64,
) -> Result<HashMap<i64, f64>, Error> {
    let mut fresh = HashMap::new();
    let column = store::tasks::column(tx.conn(), project, status.as_str())?;
    for (i, (id, revision, old)) in column.into_iter().filter(|c| c.0 != moving).enumerate() {
        let new = (i + 1) as f64;
        fresh.insert(id, new);
        if old == new {
            continue;
        }
        if !store::tasks::set_sort_order(tx.conn(), id, revision, new)? {
            return Err(Error::Internal(format!(
                "task {id} changed inside its own transaction"
            )));
        }
        let mut d = Diff::default();
        d.field("sort_order", &old, &new);
        d.field("revision", &revision, &(revision + 1));
        tx.event("task", id, "reorder", Some(&d), None)?;
    }
    Ok(fresh)
}
