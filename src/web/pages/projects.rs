use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::core::projects::{NewProject, Project, ProjectStatus, create_project, list_projects};
use crate::core::types::ProjectKey;
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::{Chrome, non_empty, page};
use crate::web::session::{Hx, Session};

#[derive(Template)]
#[template(path = "projects.html")]
struct ProjectsPage {
    chrome: Chrome,
    projects: Vec<Project>,
}

/// `/`: the first active project's board, or the project list when there is none.
pub async fn root(State(st): State<AppState>) -> Response {
    match list_projects(&st.store, ProjectStatus::Active).await {
        Ok(ps) => match ps.first() {
            Some(p) => Redirect::to(&format!("/p/{}/board", p.key)).into_response(),
            None => Redirect::to("/projects").into_response(),
        },
        Err(e) => UiError::new(e, false).into_response(),
    }
}

pub async fn list(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let run = async {
        let chrome = Chrome::load(&st, &s, &headers, "projects", uri.to_string(), None).await?;
        let projects = list_projects(&st.store, ProjectStatus::Active).await?;
        Ok(ProjectsPage { chrome, projects })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct NewProjectForm {
    key: String,
    name: String,
    description: Option<String>,
}

pub async fn create(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Form(f): Form<NewProjectForm>,
) -> Response {
    let input = NewProject {
        key: f.key.trim().to_string(),
        name: f.name.trim().to_string(),
        description: non_empty(&f.description),
        default_repo: None,
    };
    match create_project(&st.store, &s.ctx(), input).await {
        Ok(p) => Redirect::to(&format!("/p/{}/board", p.key)).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Deserialize)]
pub struct GoQuery {
    project: String,
}

/// The header's project switcher.
pub async fn go(Query(q): Query<GoQuery>) -> Response {
    match ProjectKey::parse(&q.project) {
        Ok(k) => Redirect::to(&format!("/p/{k}/board")).into_response(),
        Err(e) => UiError::new(e, false).into_response(),
    }
}
