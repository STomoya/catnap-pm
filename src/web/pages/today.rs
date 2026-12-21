use askama::Template;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::core::Error;
use crate::core::schedule::{ScheduleQuery, get_schedule};
use crate::core::task_list::TaskListItem;
use crate::core::types::ProjectKey;
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::list::Row;
use crate::web::pages::{Chrome, page};
use crate::web::session::Session;

pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub rows: Vec<Row>,
    /// Total before the 50-task cap of `get_schedule`.
    pub total: usize,
}

#[derive(Template)]
#[template(path = "today.html")]
struct TodayPage {
    chrome: Chrome,
    today: String,
    timezone: String,
    project: Option<String>,
    sections: Vec<Section>,
}

#[derive(Deserialize)]
pub struct TodayQuery {
    project: Option<String>,
}

/// Overdue, due today and ready tasks (spec 8, backed by `get_schedule`).
pub async fn today_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<TodayQuery>,
) -> Response {
    let run = async {
        let project = q
            .project
            .filter(|p| !p.is_empty())
            .map(|p| ProjectKey::parse(&p))
            .transpose()?;
        let sch = get_schedule(
            &st.store,
            &s.ctx(),
            ScheduleQuery {
                project: project.clone(),
                horizon_days: 1,
            },
        )
        .await?;
        let today = sch.today;
        let rows = |v: Vec<TaskListItem>| {
            v.into_iter()
                .map(|t| Row::new(t, today))
                .collect::<Vec<_>>()
        };
        let due_today: Vec<TaskListItem> = sch
            .due_soon
            .into_iter()
            .filter(|t| t.due_date == Some(today))
            .collect();
        let due_total = due_today.len();
        let mut chrome = Chrome::load(&st, &s, &headers, "today", uri.to_string(), None).await?;
        chrome.keep(project.as_ref().map(|p| p.to_string()));
        Ok::<_, Error>(TodayPage {
            chrome,
            today: today.to_string(),
            timezone: sch.timezone,
            project: project.map(|p| p.to_string()),
            sections: vec![
                Section {
                    id: "overdue",
                    title: "Overdue",
                    rows: rows(sch.overdue),
                    total: sch.counts.overdue,
                },
                Section {
                    id: "due-today",
                    title: "Due today",
                    rows: rows(due_today),
                    total: due_total,
                },
                Section {
                    id: "ready",
                    title: "Ready",
                    rows: rows(sch.ready),
                    total: sch.counts.ready,
                },
            ],
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}
