use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::core::links::{LinkKind, LinkRequest, link_github, remove_link};
use crate::core::types::{ProjectKey, TaskKey};
use crate::github::{CycleReport, SyncNowError};
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::non_empty;
use crate::web::session::{Hx, Session};

#[derive(Deserialize)]
pub struct LinkForm {
    kind: String,
    #[serde(rename = "ref")]
    reference: String,
    repo: Option<String>,
}

pub async fn add_link(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<LinkForm>,
) -> Response {
    let run = async {
        let task = TaskKey::parse(&key)?;
        let req = LinkRequest {
            kind: LinkKind::parse(&f.kind)?,
            reference: f.reference.trim().to_string(),
            repo: non_empty(&f.repo),
            task: task.clone(),
        };
        link_github(&st.store, st.syncer.client(), &s.ctx(), req).await?;
        Ok(task)
    };
    match run.await {
        Ok(task) => Redirect::to(&format!("/t/{task}#links")).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Deserialize)]
pub struct RemoveForm {
    task: String,
}

pub async fn remove(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(id): Path<i64>,
    Form(f): Form<RemoveForm>,
) -> Response {
    let run = async {
        let task = TaskKey::parse(&f.task)?;
        remove_link(&st.store, &s.ctx(), id).await?;
        Ok(task)
    };
    match run.await {
        Ok(task) => Redirect::to(&format!("/t/{task}#links")).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Template)]
#[template(source = "{{ msg }}", ext = "html")]
struct Status<'a> {
    msg: &'a str,
}

#[derive(Deserialize)]
pub struct SyncForm {
    project: String,
}

/// Sync now (spec 8): one poll of the project's repos, answered as a status line for htmx.
pub async fn sync_now(State(st): State<AppState>, Hx(hx): Hx, Form(f): Form<SyncForm>) -> Response {
    let key = match ProjectKey::parse(&f.project) {
        Ok(k) => k,
        Err(e) => return UiError::new(e, hx).into_response(),
    };
    let (status, msg) = match st.syncer.sync_project(&key, jiff::Timestamp::now()).await {
        Ok(r) => (StatusCode::OK, summary(&r)),
        Err(SyncNowError::Off) => (
            StatusCode::OK,
            "GitHub sync is off: no token configured.".to_string(),
        ),
        Err(SyncNowError::TooSoon { wait_secs }) => (
            StatusCode::TOO_MANY_REQUESTS,
            format!("Sync ran less than 10 s ago; wait {wait_secs} s."),
        ),
        Err(SyncNowError::Core(e)) => return UiError::new(e, hx).into_response(),
    };
    if !hx {
        return Redirect::to(&format!("/p/{key}/board")).into_response();
    }
    match (Status { msg: &msg }).render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(e) => UiError::new(crate::core::Error::Internal(e.to_string()), hx).into_response(),
    }
}

fn summary(r: &CycleReport) -> String {
    let repos = if r.repos == 1 { "repo" } else { "repos" };
    if r.failed.is_empty() {
        return format!("Synced {} {repos}.", r.repos);
    }
    let failed: Vec<String> = r
        .failed
        .iter()
        .map(|(repo, why)| format!("{repo} ({why})"))
        .collect();
    format!("Synced {} {repos}; failed: {}.", r.repos, failed.join(", "))
}
