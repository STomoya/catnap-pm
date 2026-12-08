use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Form, Json};
use serde::Deserialize;

use crate::core::Error;
use crate::core::notes::{
    Note, NoteVersion, clear_clipboard, get_clipboard, note_history, save_clipboard,
};
use crate::web::AppState;
use crate::web::error::{UiError, json_error};
use crate::web::pages::{Chrome, page};
use crate::web::session::Session;

#[derive(Template)]
#[template(path = "clipboard.html")]
struct ClipboardPage {
    chrome: Chrome,
    clip: Note,
    history: Vec<NoteVersion>,
}

pub async fn clipboard_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let run = async {
        let clip = get_clipboard(&st.store, &s.ctx()).await?;
        Ok::<_, Error>(ClipboardPage {
            chrome: Chrome::load(&st, &s, &headers, "clipboard", uri.to_string(), None).await?,
            history: note_history(&st.store, &s.ctx(), clip.info.id).await?,
            clip,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ClipJson {
    body: String,
    #[serde(default)]
    confirm_secret: bool,
}

/// Last write wins: no revision check (spec 5.13).
pub async fn save(State(st): State<AppState>, s: Session, Json(j): Json<ClipJson>) -> Response {
    match save_clipboard(&st.store, &st.cfg.notes, &s.ctx(), j.body, j.confirm_secret).await {
        Ok(n) => Json(serde_json::json!({ "revision": n.info.revision })).into_response(),
        Err(e) => json_error(e),
    }
}

#[derive(Deserialize)]
pub struct ClearForm {
    keep_history: Option<String>,
}

pub async fn clear(State(st): State<AppState>, s: Session, Form(f): Form<ClearForm>) -> Response {
    match clear_clipboard(&st.store, &st.cfg.notes, &s.ctx(), f.keep_history.is_some()).await {
        Ok(_) => Redirect::to("/clipboard").into_response(),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

/// Only the revision, so the page can tell whether another device saved without fetching the text.
pub async fn revision(State(st): State<AppState>, s: Session) -> Response {
    match get_clipboard(&st.store, &s.ctx()).await {
        Ok(n) => Json(serde_json::json!({ "revision": n.info.revision })).into_response(),
        Err(e) => json_error(e),
    }
}
