use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::core::projects::{
    NewProject, Project, ProjectPatch, ProjectStatus, create_project, get_project, list_projects,
    update_project,
};
use crate::core::types::ProjectKey;
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::{Chrome, from_textarea, non_empty, page};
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
    default_repo: Option<String>,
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
        description: non_empty(&f.description).map(|d| from_textarea(&d)),
        default_repo: non_empty(&f.default_repo),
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

#[derive(Template)]
#[template(path = "project_settings.html")]
struct SettingsPage {
    chrome: Chrome,
    project: Project,
}

/// `/p/{key}/settings`: name, description and the default repo used by GitHub sync.
pub async fn settings(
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
            "project_settings",
            uri.to_string(),
            Some(key.to_string()),
        )
        .await?;
        Ok(SettingsPage { chrome, project })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ProjectForm {
    name: String,
    description: Option<String>,
    default_repo: Option<String>,
}

pub async fn save(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<ProjectForm>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let patch = ProjectPatch {
            name: Some(f.name.trim().to_string()),
            description: Some(from_textarea(f.description.unwrap_or_default().trim())),
            default_repo: Some(non_empty(&f.default_repo)),
        };
        update_project(&st.store, &s.ctx(), &key, patch).await
    };
    match run.await {
        Ok(p) => Redirect::to(&format!("/p/{}/settings", p.key)).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
