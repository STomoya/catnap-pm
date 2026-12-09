use std::collections::HashMap;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use jiff::civil::Date;
use serde::Deserialize;

use crate::core::Error;
use crate::core::calendar::{add_days, month_grid, month_of, shift_month};
use crate::core::projects::get_project;
use crate::core::schedule::user_today;
use crate::core::task_list::{Sort, TaskFilter, TaskListItem, TaskQuery, list_tasks};
use crate::core::types::{ProjectKey, Status};
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::{Chrome, page};
use crate::web::session::Session;

/// Cards shown per day before "+N more".
const PER_DAY: usize = 4;
const MONTH_LIMIT: u32 = 200;

pub struct Card {
    pub key: String,
    pub title: String,
    pub done: bool,
    pub overdue: bool,
}

pub struct Day {
    pub date: String,
    pub num: i8,
    pub out: bool,
    pub today: bool,
    /// `sun`, `sat` or empty, for the weekend colours.
    pub weekend: &'static str,
    pub cards: Vec<Card>,
    pub more: usize,
    /// Exclusive bounds for the list link that shows every task due this day.
    pub after: String,
    pub before: String,
}

#[derive(Template)]
#[template(path = "calendar.html")]
struct CalendarPage {
    chrome: Chrome,
    project: String,
    project_name: String,
    title: String,
    prev: String,
    next: String,
    weeks: Vec<Vec<Day>>,
    truncated: bool,
}

#[derive(Deserialize)]
pub struct CalendarQuery {
    month: Option<String>,
}

pub async fn calendar_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
    Query(q): Query<CalendarQuery>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let project = get_project(&st.store, &key).await?;
        let today = user_today(&st.store, s.user_id).await?;
        let month = q
            .month
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| month_of(today));
        let (first, grid) = month_grid(&month)?;
        let last = first.last_of_month();
        let query = TaskQuery {
            filter: TaskFilter {
                project: Some(key.to_string()),
                status: Some(vec![
                    Status::Todo,
                    Status::Doing,
                    Status::Blocked,
                    Status::Done,
                ]),
                due_after: Some(add_days(first, -1)?.to_string()),
                due_before: Some(add_days(last, 1)?.to_string()),
                ..TaskFilter::default()
            },
            sort: Sort::DueDate,
            limit: MONTH_LIMIT,
            cursor: None,
        };
        let page_ = list_tasks(&st.store, &s.ctx(), query).await?;
        let truncated = page_.next_cursor.is_some();
        let mut by_day: HashMap<Date, Vec<TaskListItem>> = HashMap::new();
        for t in page_.tasks {
            if let Some(d) = t.due_date {
                by_day.entry(d).or_default().push(t);
            }
        }
        let weeks = grid
            .iter()
            .map(|w| {
                w.iter()
                    .map(|d| day(*d, first, today, by_day.remove(d).unwrap_or_default()))
                    .collect()
            })
            .collect::<Result<_, Error>>()?;
        let chrome = Chrome::load(
            &st,
            &s,
            &headers,
            "calendar",
            uri.to_string(),
            Some(key.to_string()),
        )
        .await?;
        Ok::<_, Error>(CalendarPage {
            chrome,
            project: key.to_string(),
            project_name: project.name,
            title: first.strftime("%B %Y").to_string(),
            prev: month_of(shift_month(first, -1)?),
            next: month_of(shift_month(first, 1)?),
            weeks,
            truncated,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

fn day(d: Date, first: Date, today: Date, tasks: Vec<TaskListItem>) -> Result<Day, Error> {
    let more = tasks.len().saturating_sub(PER_DAY);
    let cards = tasks
        .into_iter()
        .take(PER_DAY)
        .map(|t| Card {
            done: t.status == Status::Done,
            overdue: !t.status.is_finished() && d < today,
            key: t.key,
            title: t.title,
        })
        .collect();
    Ok(Day {
        date: d.to_string(),
        num: d.day(),
        out: d.month() != first.month(),
        weekend: match d.weekday() {
            jiff::civil::Weekday::Sunday => "sun",
            jiff::civil::Weekday::Saturday => "sat",
            _ => "",
        },
        today: d == today,
        cards,
        more,
        after: add_days(d, -1)?.to_string(),
        before: add_days(d, 1)?.to_string(),
    })
}
