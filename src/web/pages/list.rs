use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::Date;
use serde::Deserialize;

use crate::core::Error;
use crate::core::filters::{delete_filter, list_filters, save_filter};
use crate::core::projects::get_project;
use crate::core::schedule::user_today;
use crate::core::task_list::{Sort, TaskFilter, TaskListItem, TaskQuery, list_tasks};
use crate::core::tasks::{NewTask, Progress, Task, TaskPatch, create_task, update_task};
use crate::core::types::{ProjectKey, Status, TaskKey};
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::{Chrome, STATUSES, non_empty, page, status_label};
use crate::web::session::{Hx, Session, pct};

const PAGE: u32 = 50;

/// The filter bar: plain GET fields that map one-to-one onto `TaskFilter` (plan decision 3).
#[derive(Debug, Default, Deserialize)]
pub struct FilterForm {
    pub s_backlog: Option<String>,
    pub s_todo: Option<String>,
    pub s_doing: Option<String>,
    pub s_blocked: Option<String>,
    pub s_done: Option<String>,
    pub s_cancelled: Option<String>,
    pub label: Option<String>,
    pub pmax: Option<String>,
    pub q: Option<String>,
    pub due_before: Option<String>,
    pub due_after: Option<String>,
    pub ready: Option<String>,
    pub blocked: Option<String>,
    pub archived: Option<String>,
    pub sort: Option<String>,
    pub saved: Option<String>,
    pub cursor: Option<String>,
}

impl FilterForm {
    pub fn statuses(&self) -> Vec<Status> {
        let boxes = [
            (Status::Backlog, &self.s_backlog),
            (Status::Todo, &self.s_todo),
            (Status::Doing, &self.s_doing),
            (Status::Blocked, &self.s_blocked),
            (Status::Done, &self.s_done),
            (Status::Cancelled, &self.s_cancelled),
        ];
        boxes
            .into_iter()
            .filter(|(_, v)| v.is_some())
            .map(|(s, _)| s)
            .collect()
    }

    pub fn to_filter(&self, project: &ProjectKey) -> Result<TaskFilter, Error> {
        let statuses = self.statuses();
        let pmax = match non_empty(&self.pmax) {
            Some(p) => Some(
                p.parse::<u8>()
                    .map_err(|_| Error::Validation("priority must be 0 to 4".into()))?,
            ),
            None => None,
        };
        Ok(TaskFilter {
            saved_filter: non_empty(&self.saved),
            project: Some(project.to_string()),
            status: (!statuses.is_empty()).then_some(statuses),
            priority_max: pmax,
            labels: non_empty(&self.label).map(|l| {
                l.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }),
            due_before: non_empty(&self.due_before),
            due_after: non_empty(&self.due_after),
            ready: self.ready.as_ref().map(|_| true),
            blocked_by_deps: self.blocked.as_ref().map(|_| true),
            text: non_empty(&self.q),
            include_archived: self.archived.as_ref().map(|_| true),
            ..TaskFilter::default()
        })
    }

    pub fn sort(&self) -> Result<Sort, Error> {
        Ok(match self.sort.as_deref().unwrap_or("") {
            "" | "priority" => Sort::Priority,
            "due_date" => Sort::DueDate,
            "start_date" => Sort::StartDate,
            "updated_at" => Sort::UpdatedAt,
            "created_at" => Sort::CreatedAt,
            "manual" => Sort::Manual,
            other => return Err(Error::Validation(format!("unknown sort {other:?}"))),
        })
    }

    /// The fields that are set, for re-posting the current filter (saving it) without the cursor.
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        let fields = [
            ("s_backlog", &self.s_backlog),
            ("s_todo", &self.s_todo),
            ("s_doing", &self.s_doing),
            ("s_blocked", &self.s_blocked),
            ("s_done", &self.s_done),
            ("s_cancelled", &self.s_cancelled),
            ("label", &self.label),
            ("pmax", &self.pmax),
            ("q", &self.q),
            ("due_before", &self.due_before),
            ("due_after", &self.due_after),
            ("ready", &self.ready),
            ("blocked", &self.blocked),
            ("archived", &self.archived),
        ];
        fields
            .into_iter()
            .filter_map(|(k, v)| non_empty(v).map(|v| (k, v)))
            .collect()
    }

    pub fn checked(&self, s: &Status) -> bool {
        self.statuses().contains(s)
    }

    pub fn val<'a>(&self, v: &'a Option<String>) -> &'a str {
        v.as_deref().unwrap_or("")
    }
}

/// One table row, precomputed so the template stays logic-free.
pub struct Row {
    pub key: String,
    pub title: String,
    pub status: &'static str,
    pub status_label: &'static str,
    pub priority: u8,
    pub due: String,
    pub overdue: bool,
    pub progress: Option<String>,
    pub labels: String,
    pub revision: i64,
}

impl Row {
    pub fn new(t: TaskListItem, today: Date) -> Row {
        Row::build(
            t.key,
            t.title,
            t.status,
            t.priority,
            t.due_date,
            t.subtask_progress,
            &t.labels,
            t.revision,
            today,
        )
    }

    pub fn from_task(t: Task, today: Date) -> Row {
        Row::build(
            t.key,
            t.title,
            t.status,
            t.priority,
            t.due_date,
            t.subtask_progress,
            &t.labels,
            t.revision,
            today,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        key: String,
        title: String,
        status: Status,
        priority: u8,
        due: Option<Date>,
        progress: Option<Progress>,
        labels: &[String],
        revision: i64,
        today: Date,
    ) -> Row {
        let open = !matches!(status, Status::Done | Status::Cancelled);
        Row {
            overdue: open && due.is_some_and(|d| d < today),
            due: due.map(|d| d.to_string()).unwrap_or_default(),
            status: status.as_str(),
            status_label: status_label(status),
            progress: progress.map(|p| format!("{}/{}", p.done, p.total)),
            labels: labels.join(", "),
            key,
            title,
            priority,
            revision,
        }
    }
}

#[derive(Template)]
#[template(path = "list.html")]
struct ListPage {
    chrome: Chrome,
    project: String,
    project_name: String,
    f: FilterForm,
    rows: Vec<Row>,
    more: Option<String>,
    statuses: [Status; 6],
    saved: Vec<String>,
}

impl ListPage {
    fn status_label(&self, s: &Status) -> &'static str {
        status_label(*s)
    }
}

#[derive(Template)]
#[template(path = "_task_row.html")]
pub struct RowFragment {
    pub t: Row,
    pub statuses: [Status; 6],
}

impl RowFragment {
    fn status_label(&self, s: &Status) -> &'static str {
        status_label(*s)
    }
}

pub async fn list(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
    Query(f): Query<FilterForm>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let project = get_project(&st.store, &key).await?;
        let filter = f.to_filter(&key)?;
        let q = TaskQuery {
            filter,
            sort: f.sort()?,
            limit: PAGE,
            cursor: non_empty(&f.cursor),
        };
        let page_ = list_tasks(&st.store, &s.ctx(), q).await?;
        let today = user_today(&st.store, s.user_id).await?;
        let more = page_.next_cursor.map(|c| {
            format!(
                "/p/{key}/list?{}",
                with_cursor(uri.query().unwrap_or(""), &c)
            )
        });
        let chrome = Chrome::load(
            &st,
            &s,
            &headers,
            "list",
            uri.to_string(),
            Some(key.to_string()),
        )
        .await?;
        Ok::<_, Error>(ListPage {
            chrome,
            project: key.to_string(),
            project_name: project.name,
            rows: page_
                .tasks
                .into_iter()
                .map(|t| Row::new(t, today))
                .collect(),
            more,
            saved: list_filters(&st.store, s.user_id)
                .await?
                .into_iter()
                .map(|(n, _)| n)
                .collect(),
            f,
            statuses: STATUSES,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

/// The current query with `cursor` replaced.
fn with_cursor(query: &str, cursor: &str) -> String {
    let mut parts: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("cursor="))
        .map(str::to_owned)
        .collect();
    parts.push(format!("cursor={}", pct(cursor)));
    parts.join("&")
}

#[derive(Deserialize)]
pub struct InlineForm {
    revision: i64,
    title: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    due_date: Option<String>,
}

/// Inline edit of one cell: carries the revision the row was rendered with (spec 5.9).
pub async fn inline_edit(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<InlineForm>,
) -> Response {
    let run = async {
        let key = TaskKey::parse(&key)?;
        let patch = TaskPatch {
            expected_revision: Some(f.revision),
            title: f.title,
            status: f.status.as_deref().map(Status::parse).transpose()?,
            priority: match f.priority.as_deref() {
                Some(p) => Some(
                    p.parse::<u8>()
                        .map_err(|_| Error::Validation("priority must be 0 to 4".into()))?,
                ),
                None => None,
            },
            due_date: f
                .due_date
                .map(|d| (!d.trim().is_empty()).then(|| d.trim().to_string())),
            ..TaskPatch::default()
        };
        let w = update_task(&st.store, &s.ctx(), &key, patch).await?;
        Ok::<_, Error>(Row::from_task(
            w.task,
            user_today(&st.store, s.user_id).await?,
        ))
    };
    match run.await {
        Ok(r) => page(&RowFragment {
            t: r,
            statuses: STATUSES,
        }),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Deserialize)]
pub struct NewTaskForm {
    project: String,
    title: String,
    status: Option<String>,
    priority: Option<String>,
    due_date: Option<String>,
}

pub async fn create(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Form(f): Form<NewTaskForm>,
) -> Response {
    let run = async {
        let mut n = NewTask::new(ProjectKey::parse(&f.project)?, f.title.trim());
        n.status = non_empty(&f.status)
            .as_deref()
            .map(Status::parse)
            .transpose()?;
        n.priority = match non_empty(&f.priority) {
            Some(p) => Some(
                p.parse::<u8>()
                    .map_err(|_| Error::Validation("priority must be 0 to 4".into()))?,
            ),
            None => None,
        };
        n.due_date = non_empty(&f.due_date);
        create_task(&st.store, &s.ctx(), n).await
    };
    match run.await {
        Ok(t) => Redirect::to(&format!("/t/{}", t.key)).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveFilterForm {
    name: String,
    project: String,
    #[serde(flatten)]
    f: FilterForm,
}

/// Saves the list's current filter fields under a name; the project and any applied saved filter are left out so it works in every project.
pub async fn save_filter_route(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Form(form): Form<SaveFilterForm>,
) -> Response {
    let run = async {
        let project = ProjectKey::parse(&form.project)?;
        let mut filter = form.f.to_filter(&project)?;
        filter.project = None;
        filter.saved_filter = None;
        save_filter(&st.store, &s.ctx(), &form.name, &filter).await?;
        Ok::<_, Error>(format!("/p/{project}/list?saved={}", pct(form.name.trim())))
    };
    match run.await {
        Ok(to) => Redirect::to(&to).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Deserialize)]
pub struct DeleteFilterForm {
    project: String,
}

pub async fn delete_filter_route(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(name): Path<String>,
    Form(form): Form<DeleteFilterForm>,
) -> Response {
    let run = async {
        let project = ProjectKey::parse(&form.project)?;
        delete_filter(&st.store, &s.ctx(), &name).await?;
        Ok::<_, Error>(format!("/p/{project}/list"))
    };
    match run.await {
        Ok(to) => Redirect::to(&to).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
