use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Form, Json};
use serde::Deserialize;

use crate::core::Error;
use crate::core::notes::{
    Note, NoteInfo, NoteVersion, SaveNote, archive_note, create_note, get_clipboard, get_note,
    list_notes, note_history, restore_note, restore_note_version, update_note,
};
use crate::web::AppState;
use crate::web::error::{UiError, json_error};
use crate::web::markdown;
use crate::web::pages::{Chrome, non_empty, page};
use crate::web::session::Session;

pub struct Viewed {
    pub note: Note,
    pub html: String,
    pub history: Vec<NoteVersion>,
}

#[derive(Template)]
#[template(path = "notes.html")]
struct NotesPage {
    chrome: Chrome,
    notes: Vec<NoteInfo>,
    q: String,
    tag: String,
    trash: bool,
    viewed: Option<Viewed>,
}

#[derive(Deserialize)]
pub struct NotesQuery {
    q: Option<String>,
    tag: Option<String>,
    trash: Option<String>,
    id: Option<i64>,
    project: Option<String>,
}

pub async fn notes_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<NotesQuery>,
) -> Response {
    let run = async {
        let ctx = s.ctx();
        let (text, tag) = (non_empty(&q.q), non_empty(&q.tag));
        let trash = q.trash.is_some();
        let notes = list_notes(&st.store, &ctx, text.as_deref(), tag.as_deref(), trash).await?;
        let viewed = match q.id {
            Some(id) => {
                let note = get_note(&st.store, &ctx, id).await?;
                Some(Viewed {
                    html: markdown::render(&note.body),
                    history: note_history(&st.store, &ctx, id).await?,
                    note,
                })
            }
            None => None,
        };
        let mut chrome = Chrome::load(&st, &s, &headers, "notes", uri.to_string(), None).await?;
        chrome.keep(q.project);
        Ok::<_, Error>(NotesPage {
            chrome,
            notes,
            q: text.unwrap_or_default(),
            tag: tag.unwrap_or_default(),
            trash,
            viewed,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

/// The editor's JSON body: sent as JSON so line breaks arrive exactly as typed (spec 5.13).
#[derive(Deserialize)]
pub struct NoteJson {
    title: String,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    pinned: bool,
    expected_revision: Option<i64>,
    #[serde(default)]
    confirm_secret: bool,
}

impl From<NoteJson> for SaveNote {
    fn from(j: NoteJson) -> SaveNote {
        SaveNote {
            title: j.title,
            body: j.body,
            tags: j.tags,
            pinned: j.pinned,
            expected_revision: j.expected_revision,
            confirm_secret: j.confirm_secret,
        }
    }
}

fn note_json(r: Result<Note, Error>) -> Response {
    match r {
        Ok(n) => Json(n).into_response(),
        Err(e) => json_error(e),
    }
}

pub async fn create(State(st): State<AppState>, s: Session, Json(j): Json<NoteJson>) -> Response {
    note_json(create_note(&st.store, &st.cfg.notes, &s.ctx(), j.into()).await)
}

pub async fn update(
    State(st): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Json(j): Json<NoteJson>,
) -> Response {
    note_json(update_note(&st.store, &st.cfg.notes, &s.ctx(), id, j.into()).await)
}

pub async fn archive(State(st): State<AppState>, s: Session, Path(id): Path<i64>) -> Response {
    match archive_note(&st.store, &s.ctx(), id).await {
        Ok(_) => Redirect::to("/notes").into_response(),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

pub async fn restore(State(st): State<AppState>, s: Session, Path(id): Path<i64>) -> Response {
    match restore_note(&st.store, &st.cfg.notes, &s.ctx(), id).await {
        Ok(_) => Redirect::to(&format!("/notes?id={id}")).into_response(),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct RevisionForm {
    revision: i64,
}

/// Restores a version of a note or of the Clipboard, then returns to the page it came from.
pub async fn restore_version(
    State(st): State<AppState>,
    s: Session,
    Path((id, rev)): Path<(i64, i64)>,
    Form(f): Form<RevisionForm>,
) -> Response {
    let ctx = s.ctx();
    let run = async {
        restore_note_version(&st.store, &st.cfg.notes, &ctx, id, rev, f.revision).await?;
        let clip = get_clipboard(&st.store, &ctx).await?;
        Ok::<_, Error>(if clip.info.id == id {
            "/clipboard".to_string()
        } else {
            format!("/notes?id={id}")
        })
    };
    match run.await {
        Ok(to) => Redirect::to(&to).into_response(),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct PreviewForm {
    body: String,
}

/// The editor's live preview, rendered by the same sanitizing renderer as saved notes.
pub async fn preview(Form(f): Form<PreviewForm>) -> Response {
    Html(markdown::render(&f.body)).into_response()
}
