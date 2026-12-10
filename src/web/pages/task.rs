use std::collections::HashMap;

use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};

use crate::core::Error;
use crate::core::deps::{DepLink, DepSpec, DepType};
use crate::core::links::Link;
use crate::core::projects::get_project;
use crate::core::tasks::{
    Comment, Task, TaskBrief, TaskDetail, TaskPatch, add_comment, get_task, update_task,
};
use crate::core::types::{ProjectKey, Status, TaskKey};
use crate::web::AppState;
use crate::web::error::{UiError, message_of, status_of};
use crate::web::markdown;
use crate::web::pages::{Chrome, STATUSES, activity, from_textarea, page, status_label};
use crate::web::session::{Hx, Session};

const COMMENTS: u32 = 100;

/// The edit form's values: the task's own, or what the person submitted when a save failed.
pub struct EditValues {
    pub revision: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub priority: String,
    pub start_date: String,
    pub due_date: String,
    pub estimate_minutes: String,
    pub labels: String,
    pub parent: String,
    pub milestone: bool,
}

impl EditValues {
    fn from_task(t: &Task) -> EditValues {
        EditValues {
            revision: t.revision.to_string(),
            title: t.title.clone(),
            body: t.body.clone(),
            status: t.status.as_str().into(),
            priority: t.priority.to_string(),
            start_date: t.start_date.map(|d| d.to_string()).unwrap_or_default(),
            due_date: t.due_date.map(|d| d.to_string()).unwrap_or_default(),
            estimate_minutes: t
                .estimate_minutes
                .map(|m| m.to_string())
                .unwrap_or_default(),
            labels: t.labels.join(", "),
            parent: t.parent.clone().unwrap_or_default(),
            milestone: t.is_milestone,
        }
    }

    fn from_form(f: &HashMap<String, String>) -> EditValues {
        let get = |k: &str| f.get(k).cloned().unwrap_or_default();
        EditValues {
            revision: get("revision"),
            title: get("title"),
            body: get("body"),
            status: get("status"),
            priority: get("priority"),
            start_date: get("start_date"),
            due_date: get("due_date"),
            estimate_minutes: get("estimate_minutes"),
            labels: get("labels"),
            parent: get("parent"),
            milestone: f.contains_key("milestone"),
        }
    }
}

pub struct CommentView {
    pub author: String,
    pub at: String,
    pub html: String,
}

#[derive(Template)]
#[template(path = "task.html")]
struct TaskPage {
    chrome: Chrome,
    t: Task,
    status_label: &'static str,
    body_html: String,
    subtasks: Vec<TaskBrief>,
    depends_on: Vec<DepLink>,
    dependents: Vec<DepLink>,
    comments: Vec<CommentView>,
    links: Vec<Link>,
    default_repo: String,
    form: EditValues,
    error: Option<(String, Option<String>)>,
    feed: activity::Feed,
    statuses: [Status; 6],
    dep_types: [&'static str; 4],
}

impl TaskPage {
    fn label(&self, s: &Status) -> &'static str {
        status_label(*s)
    }

    /// GitHub supplies link URLs; only https ones become clickable.
    fn web_url<'a>(&self, l: &'a Link) -> Option<&'a str> {
        l.url.as_deref().filter(|u| u.starts_with("https://"))
    }
}

pub async fn detail(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
) -> Response {
    match render(&st, &s, &headers, &uri, &key, None, None).await {
        Ok(r) => r,
        Err(e) => UiError::new(e, false).into_response(),
    }
}

async fn render(
    st: &AppState,
    s: &Session,
    headers: &HeaderMap,
    uri: &Uri,
    key: &str,
    form: Option<EditValues>,
    failure: Option<&Error>,
) -> Result<Response, Error> {
    let key = TaskKey::parse(key)?;
    let TaskDetail {
        task,
        subtasks,
        dependencies,
        comments,
        links,
    } = get_task(&st.store, &key, COMMENTS, None).await?;
    let default_repo = get_project(&st.store, &ProjectKey::parse(&task.project)?)
        .await?
        .default_repo
        .unwrap_or_default();
    let chrome = Chrome::load(
        st,
        s,
        headers,
        "",
        uri.to_string(),
        Some(task.project.clone()),
    )
    .await?;
    let feed = activity::feed(st, s, &activity::FeedQuery::for_task(&task.key)).await?;
    let p = TaskPage {
        chrome,
        status_label: status_label(task.status),
        body_html: markdown::render(&task.body),
        subtasks,
        depends_on: dependencies.depends_on,
        dependents: dependencies.dependents,
        comments: comments.into_iter().map(comment_view).collect(),
        links,
        default_repo,
        form: form.unwrap_or_else(|| EditValues::from_task(&task)),
        error: failure.map(|e| (message_of(e), conflict_detail(e))),
        feed,
        t: task,
        statuses: STATUSES,
        dep_types: [
            "finish_to_start",
            "start_to_start",
            "finish_to_finish",
            "start_to_finish",
        ],
    };
    let status = failure.map_or(StatusCode::OK, status_of);
    Ok((status, page(&p)).into_response())
}

fn conflict_detail(e: &Error) -> Option<String> {
    match e {
        Error::Conflict {
            current_revision, ..
        } => Some(format!(
            "Your changes are kept in the form below. The task is now at rev {current_revision}; reload to edit that version."
        )),
        _ => None,
    }
}

fn comment_view(c: Comment) -> CommentView {
    CommentView {
        html: markdown::render(&c.body),
        author: c.author,
        at: c.created_at,
    }
}

/// The full edit form; labels and dependencies are diffed against the task as it is now.
pub async fn save(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let run = async {
        let k = TaskKey::parse(&key)?;
        let current = get_task(&st.store, &k, 0, None).await?.task;
        let patch = patch_from(&f, &current)?;
        update_task(&st.store, &s.ctx(), &k, patch).await
    };
    match run.await {
        Ok(_) => Redirect::to(&format!("/t/{key}")).into_response(),
        Err(e) => match render(
            &st,
            &s,
            &headers,
            &uri,
            &key,
            Some(EditValues::from_form(&f)),
            Some(&e),
        )
        .await
        {
            Ok(r) => r,
            Err(e2) => UiError::new(e2, false).into_response(),
        },
    }
}

fn patch_from(f: &HashMap<String, String>, current: &Task) -> Result<TaskPatch, Error> {
    let text = |k: &str| f.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
    let optional = |k: &str| {
        let v = text(k);
        (!v.is_empty()).then_some(v)
    };
    let revision = text("revision")
        .parse::<i64>()
        .map_err(|_| Error::Validation("the form has no valid revision; reload the page".into()))?;
    let priority = text("priority")
        .parse::<u8>()
        .map_err(|_| Error::Validation("priority must be 0 to 4".into()))?;
    let estimate = optional("estimate_minutes")
        .map(|m| {
            m.parse::<i64>()
                .map_err(|_| Error::Validation("estimate must be whole minutes".into()))
        })
        .transpose()?;
    let wanted: Vec<String> = text("labels")
        .split(',')
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    // Labels are global and unique ignoring case, so a case-only change keeps the existing label.
    let has = |list: &[String], l: &str| list.iter().any(|x| x.to_lowercase() == l.to_lowercase());
    let labels_add = wanted
        .iter()
        .filter(|l| !has(&current.labels, l))
        .cloned()
        .collect();
    let labels_remove = current
        .labels
        .iter()
        .filter(|l| !has(&wanted, l))
        .cloned()
        .collect();
    let depends_on_add = match optional("dep_task") {
        Some(t) => vec![DepSpec {
            task: TaskKey::parse(&t)?,
            dep_type: dep_type(&text("dep_type"))?,
            lag_days: optional("dep_lag")
                .map(|l| {
                    l.parse::<i64>()
                        .map_err(|_| Error::Validation("lag must be whole days".into()))
                })
                .transpose()?
                .unwrap_or(0),
        }],
        None => Vec::new(),
    };
    let depends_on_remove = f
        .keys()
        .filter_map(|k| k.strip_prefix("rm_dep_"))
        .map(TaskKey::parse)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(TaskPatch {
        expected_revision: Some(revision),
        title: Some(text("title")),
        // The body is stored as typed apart from line endings; only the single-line fields are trimmed.
        body: Some(from_textarea(f.get("body").map_or("", String::as_str))),
        status: Some(Status::parse(&text("status"))?),
        priority: Some(priority),
        parent: Some(optional("parent").map(|p| TaskKey::parse(&p)).transpose()?),
        start_date: Some(optional("start_date")),
        due_date: Some(optional("due_date")),
        estimate_minutes: Some(estimate),
        is_milestone: Some(f.contains_key("milestone")),
        labels_add,
        labels_remove,
        depends_on_add,
        depends_on_remove,
        shift_dependents: f.contains_key("shift_dependents"),
        note: optional("note"),
        ..TaskPatch::default()
    })
}

fn dep_type(s: &str) -> Result<DepType, Error> {
    if s.is_empty() {
        return Ok(DepType::FinishToStart);
    }
    DepType::parse(s).map_err(|_| Error::Validation(format!("unknown dependency type {s:?}")))
}

#[derive(serde::Deserialize)]
pub struct CommentForm {
    body: String,
}

pub async fn comment(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<CommentForm>,
) -> Response {
    let run = async {
        let k = TaskKey::parse(&key)?;
        add_comment(&st.store, &s.ctx(), &k, from_textarea(&f.body)).await
    };
    match run.await {
        Ok(_) => Redirect::to(&format!("/t/{key}#comments")).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(serde::Deserialize)]
pub struct RevisionForm {
    revision: i64,
}

pub async fn archive(
    st: State<AppState>,
    s: Session,
    hx: Hx,
    key: Path<String>,
    f: Form<RevisionForm>,
) -> Response {
    set_archived(st, s, hx, key, f, true).await
}

pub async fn unarchive(
    st: State<AppState>,
    s: Session,
    hx: Hx,
    key: Path<String>,
    f: Form<RevisionForm>,
) -> Response {
    set_archived(st, s, hx, key, f, false).await
}

async fn set_archived(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<RevisionForm>,
    archived: bool,
) -> Response {
    let run = async {
        let k = TaskKey::parse(&key)?;
        let patch = TaskPatch {
            expected_revision: Some(f.revision),
            archived: Some(archived),
            ..TaskPatch::default()
        };
        update_task(&st.store, &s.ctx(), &k, patch).await
    };
    match run.await {
        Ok(_) => Redirect::to(&format!("/t/{key}")).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
