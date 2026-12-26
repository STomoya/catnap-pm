use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::civil::Date;
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::calendar;
use crate::core::store::filter::{self, CursorPos};
use crate::core::store::tasks::TaskRow;
use crate::core::store::{self, Store, fts};
use crate::core::tasks::Progress;
use crate::core::types::{ProjectKey, Status, TaskKey, deserialize_some, parse_date};
use crate::core::{Ctx, Error};

const MAX_LIMIT: u32 = 200;

/// The shared task filter (schema in `mcp-tools.json`, `list_tasks.filter`). All fields are ANDed.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskFilter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<Status>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_max: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_some",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_by_deps: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_github_link: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_archived: Option<bool>,
}

impl TaskFilter {
    /// `self`'s fields override `base`'s; the result never references a saved filter.
    fn refine(self, base: TaskFilter) -> TaskFilter {
        TaskFilter {
            saved_filter: None,
            project: self.project.or(base.project),
            status: self.status.or(base.status),
            priority_max: self.priority_max.or(base.priority_max),
            labels: self.labels.or(base.labels),
            parent: self.parent.or(base.parent),
            due_before: self.due_before.or(base.due_before),
            due_after: self.due_after.or(base.due_after),
            start_before: self.start_before.or(base.start_before),
            start_after: self.start_after.or(base.start_after),
            overdue: self.overdue.or(base.overdue),
            ready: self.ready.or(base.ready),
            blocked_by_deps: self.blocked_by_deps.or(base.blocked_by_deps),
            has_github_link: self.has_github_link.or(base.has_github_link),
            text: self.text.or(base.text),
            include_archived: self.include_archived.or(base.include_archived),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        if let Some(p) = &self.project {
            ProjectKey::parse(p)?;
        }
        if let Some(Some(k)) = &self.parent {
            TaskKey::parse(k)?;
        }
        if self.priority_max.is_some_and(|p| p > 4) {
            return Err(Error::Validation("priority_max must be 0 to 4".into()));
        }
        let dates = [
            ("due_before", &self.due_before),
            ("due_after", &self.due_after),
            ("start_before", &self.start_before),
            ("start_after", &self.start_after),
        ];
        for (field, d) in dates {
            if let Some(d) = d {
                parse_date(field, d)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Priority,
    DueDate,
    StartDate,
    UpdatedAt,
    CreatedAt,
    Manual,
}

impl Sort {
    fn as_str(self) -> &'static str {
        match self {
            Sort::Priority => "priority",
            Sort::DueDate => "due_date",
            Sort::StartDate => "start_date",
            Sort::UpdatedAt => "updated_at",
            Sort::CreatedAt => "created_at",
            Sort::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskQuery {
    pub filter: TaskFilter,
    pub sort: Sort,
    pub limit: u32,
    pub cursor: Option<String>,
}

/// A brief task row for lists.
#[derive(Debug, Clone, Serialize)]
pub struct TaskListItem {
    pub key: String,
    pub title: String,
    pub status: Status,
    pub priority: u8,
    pub start_date: Option<Date>,
    pub due_date: Option<Date>,
    pub parent: Option<String>,
    pub is_milestone: bool,
    pub labels: Vec<String>,
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtask_progress: Option<Progress>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskPage {
    pub tasks: Vec<TaskListItem>,
    pub next_cursor: Option<String>,
}

/// Lists tasks matching a filter, sorted, with keyset pagination through an opaque cursor.
pub async fn list_tasks(store: &Store, ctx: &Ctx, q: TaskQuery) -> Result<TaskPage, Error> {
    if !(1..=MAX_LIMIT).contains(&q.limit) {
        return Err(Error::Validation(format!("limit must be 1 to {MAX_LIMIT}")));
    }
    let after = q
        .cursor
        .as_deref()
        .map(|c| decode_cursor(c, q.sort))
        .transpose()?;
    let user_id = ctx.user_id;
    store
        .read(move |c| {
            let f = resolve(c, user_id, q.filter)?;
            let today = calendar::today(&store::auth::user_timezone(c, user_id)?)?;
            let run = |f: &TaskFilter| {
                let (sql, params) = filter::compile(f, today, q.sort, after.as_ref(), q.limit + 1);
                filter::query(c, &sql, &params)
            };
            let mut rows = match f.text.clone() {
                Some(text) => fts::match_with_fallback(&text, |t| {
                    let mut with_text = f.clone();
                    with_text.text = Some(t.to_string());
                    run(&with_text)
                })?,
                None => run(&f)?,
            };
            let more = rows.len() > q.limit as usize;
            rows.truncate(q.limit as usize);
            let next_cursor = match rows.last() {
                Some(last) if more => Some(encode_cursor(q.sort, last)),
                _ => None,
            };
            let tasks = rows
                .into_iter()
                .map(|r| list_item(c, r))
                .collect::<Result<_, _>>()?;
            Ok(TaskPage { tasks, next_cursor })
        })
        .await
}

fn resolve(c: &Connection, user_id: i64, f: TaskFilter) -> Result<TaskFilter, Error> {
    let f = match f.saved_filter.clone() {
        Some(name) => {
            let stored = filter::saved_filter_query(c, user_id, &name)?
                .ok_or_else(|| Error::NotFound(format!("saved filter {name:?} not found")))?;
            let base: TaskFilter = serde_json::from_str(&stored).map_err(|e| {
                Error::Validation(format!("saved filter {name:?} is not a valid filter: {e}"))
            })?;
            if base.saved_filter.is_some() {
                return Err(Error::Validation(format!(
                    "saved filter {name:?} references another saved filter"
                )));
            }
            f.refine(base)
        }
        None => f,
    };
    f.validate()?;
    Ok(f)
}

pub(crate) fn list_item(c: &Connection, r: TaskRow) -> Result<TaskListItem, Error> {
    let labels = store::labels::for_task(c, r.id)?;
    let (done, total) = store::tasks::progress(c, r.id)?;
    let date = |field: &str, d: Option<String>| d.map(|d| parse_date(field, &d)).transpose();
    Ok(TaskListItem {
        status: Status::parse(&r.status).map_err(|e| Error::Internal(e.to_string()))?,
        priority: u8::try_from(r.priority).map_err(|e| Error::Internal(e.to_string()))?,
        start_date: date("start_date", r.start_date)?,
        due_date: date("due_date", r.due_date)?,
        subtask_progress: (total > 0).then_some(Progress { done, total }),
        labels,
        key: r.key,
        title: r.title,
        parent: r.parent_key,
        is_milestone: r.is_milestone,
        revision: r.revision,
    })
}

fn encode_cursor(sort: Sort, last: &TaskRow) -> String {
    let v = match filter::sort_value(sort, last) {
        SqlValue::Integer(i) => json!(i),
        SqlValue::Real(f) => json!(f),
        SqlValue::Text(s) => json!(s),
        SqlValue::Null | SqlValue::Blob(_) => Value::Null,
    };
    let raw = json!({"sort": sort.as_str(), "v": v, "id": last.id}).to_string();
    URL_SAFE_NO_PAD.encode(raw)
}

fn decode_cursor(cursor: &str, sort: Sort) -> Result<CursorPos, Error> {
    let bad = || Error::Validation("invalid cursor; start again without one".into());
    let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| bad())?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if v["sort"].as_str() != Some(sort.as_str()) {
        return Err(Error::Validation(
            "this cursor belongs to another sort; start again without one".into(),
        ));
    }
    let id = v["id"].as_i64().ok_or_else(bad)?;
    let value = match sort {
        Sort::Priority => v["v"].as_i64().map(SqlValue::Integer),
        Sort::Manual => v["v"].as_f64().map(SqlValue::Real),
        _ => v["v"].as_str().map(|s| SqlValue::Text(s.to_string())),
    }
    .ok_or_else(bad)?;
    Ok(CursorPos { v: value, id })
}
