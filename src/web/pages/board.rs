use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use jiff::civil::Date;
use serde::Deserialize;

use crate::core::Error;
use crate::core::projects::get_project;
use crate::core::schedule::user_today;
use crate::core::task_list::{Sort, TaskFilter, TaskQuery, list_tasks};
use crate::core::tasks::{Reorder, reorder_task};
use crate::core::types::{ProjectKey, Status, TaskKey};
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::list::Row;
use crate::web::pages::{Chrome, non_empty, page, status_label};
use crate::web::session::{Hx, Session};

/// Cards per column; a column longer than this shows a link to the filtered list.
const CARDS: u32 = 200;
const COLUMNS: [Status; 4] = [Status::Todo, Status::Doing, Status::Blocked, Status::Done];

pub struct Column {
    pub status: &'static str,
    pub label: &'static str,
    pub cards: Vec<Row>,
    pub more: bool,
}

#[derive(Template)]
#[template(path = "_board.html")]
struct BoardFragment {
    project: String,
    columns: Vec<Column>,
    backlog: Column,
}

#[derive(Template)]
#[template(path = "board.html")]
struct BoardPage {
    chrome: Chrome,
    project: String,
    project_name: String,
    board: BoardFragment,
}

async fn column(
    st: &AppState,
    s: &Session,
    project: &ProjectKey,
    status: Status,
    today: Date,
) -> Result<Column, Error> {
    let q = TaskQuery {
        filter: TaskFilter {
            project: Some(project.to_string()),
            status: Some(vec![status]),
            ..TaskFilter::default()
        },
        sort: Sort::Manual,
        limit: CARDS,
        cursor: None,
    };
    let p = list_tasks(&st.store, &s.ctx(), q).await?;
    Ok(Column {
        status: status.as_str(),
        label: status_label(status),
        more: p.next_cursor.is_some(),
        cards: p.tasks.into_iter().map(|t| Row::new(t, today)).collect(),
    })
}

async fn board(st: &AppState, s: &Session, project: &ProjectKey) -> Result<BoardFragment, Error> {
    let today = user_today(&st.store, s.user_id).await?;
    let mut columns = Vec::new();
    for status in COLUMNS {
        columns.push(column(st, s, project, status, today).await?);
    }
    Ok(BoardFragment {
        project: project.to_string(),
        columns,
        backlog: column(st, s, project, Status::Backlog, today).await?,
    })
}

pub async fn board_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let project = get_project(&st.store, &key).await?;
        let chrome = Chrome::load(
            &st,
            &s,
            &headers,
            "board",
            uri.to_string(),
            Some(key.to_string()),
        )
        .await?;
        Ok::<_, Error>(BoardPage {
            chrome,
            project: key.to_string(),
            project_name: project.name,
            board: board(&st, &s, &key).await?,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct MoveForm {
    revision: i64,
    status: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

/// A drag or `H`/`L` move; answers with the whole board so every card carries its new revision.
pub async fn move_card(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<MoveForm>,
) -> Response {
    let run = async {
        let k = TaskKey::parse(&key)?;
        let r = Reorder {
            status: non_empty(&f.status)
                .as_deref()
                .map(Status::parse)
                .transpose()?,
            after: non_empty(&f.after)
                .as_deref()
                .map(TaskKey::parse)
                .transpose()?,
            before: non_empty(&f.before)
                .as_deref()
                .map(TaskKey::parse)
                .transpose()?,
            expected_revision: Some(f.revision),
        };
        reorder_task(&st.store, &s.ctx(), &k, r).await?;
        board(&st, &s, &k.project).await
    };
    match run.await {
        Ok(b) => page(&b),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
