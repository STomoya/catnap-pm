use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::core::Error;
use crate::core::documents::{
    DeleteDoc, DocContent, DocInfo, DocVersion, WriteDoc, delete_document, document_history,
    document_usage, list_documents, read_document, write_document,
};
use crate::core::types::ProjectKey;
use crate::web::AppState;
use crate::web::error::{UiError, message_of, status_of};
use crate::web::markdown;
use crate::web::pages::{Chrome, from_textarea, non_empty, page};
use crate::web::session::{Hx, Session, pct};

pub struct Usage {
    pub count: i64,
    pub max_count: u32,
    pub kib: i64,
    pub max_kib: u64,
}

pub struct Viewed {
    pub doc: DocContent,
    pub html: String,
    pub history: Vec<DocVersion>,
}

#[derive(Template)]
#[template(path = "docs.html")]
struct DocsPage {
    chrome: Chrome,
    project: String,
    docs: Vec<DocInfo>,
    archived: bool,
    usage: Usage,
    viewed: Option<Viewed>,
}

#[derive(Template)]
#[template(path = "doc_edit.html")]
struct EditPage {
    chrome: Chrome,
    project: String,
    path: String,
    content: String,
    revision: String,
    note: String,
    /// `(message, saved revision)` when a save failed.
    error: Option<(String, Option<i64>)>,
}

fn is_markdown(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".md") || p.ends_with(".markdown")
}

fn render_doc(path: &str, content: &str) -> String {
    if is_markdown(path) {
        markdown::render(content)
    } else {
        markdown::plain(content)
    }
}

fn view_url(project: &str, path: &str) -> String {
    format!("/p/{project}/docs?path={}", pct(path))
}

#[derive(Deserialize)]
pub struct DocsQuery {
    path: Option<String>,
    archived: Option<String>,
}

pub async fn docs(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
    Query(q): Query<DocsQuery>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let archived = q.archived.is_some();
        let docs = list_documents(&st.store, &key, None, archived).await?;
        let (count, bytes) = document_usage(&st.store, &key).await?;
        let lim = &st.cfg.documents;
        let viewed = match non_empty(&q.path) {
            Some(path) => {
                let doc = read_document(&st.store, &key, path.clone(), None).await?;
                Some(Viewed {
                    html: render_doc(&doc.info.path, &doc.content),
                    history: document_history(&st.store, &key, &path).await?,
                    doc,
                })
            }
            None => None,
        };
        Ok::<_, Error>(DocsPage {
            chrome: Chrome::load(
                &st,
                &s,
                &headers,
                "docs",
                uri.to_string(),
                Some(key.to_string()),
            )
            .await?,
            project: key.to_string(),
            docs,
            archived,
            usage: Usage {
                count,
                max_count: lim.max_per_project,
                kib: bytes / 1024,
                max_kib: lim.max_project_bytes / 1024,
            },
            viewed,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct EditQuery {
    path: Option<String>,
}

pub async fn edit(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
    Query(q): Query<EditQuery>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let (path, content, revision) = match non_empty(&q.path) {
            Some(p) => {
                let d = read_document(&st.store, &key, p, None).await?;
                (d.info.path, d.content, d.info.revision.to_string())
            }
            None => (String::new(), String::new(), String::new()),
        };
        Ok::<_, Error>(EditPage {
            chrome: Chrome::load(
                &st,
                &s,
                &headers,
                "docs",
                uri.to_string(),
                Some(key.to_string()),
            )
            .await?,
            project: key.to_string(),
            path,
            content,
            revision,
            note: String::new(),
            error: None,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveForm {
    path: String,
    content: String,
    revision: Option<String>,
    note: Option<String>,
}

fn revision_of(v: &Option<String>) -> Result<Option<i64>, Error> {
    non_empty(v)
        .map(|r| {
            r.parse::<i64>().map_err(|_| {
                Error::Validation("the form has no valid revision; reload the page".into())
            })
        })
        .transpose()
}

/// Saves the editor; on failure re-renders it with the person's text and, for a conflict, the saved revision.
pub async fn save(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
    Form(f): Form<SaveForm>,
) -> Response {
    let run = async {
        let project = ProjectKey::parse(&key)?;
        let w = WriteDoc {
            project,
            path: f.path.clone(),
            content: from_textarea(&f.content),
            expected_revision: revision_of(&f.revision)?,
            note: non_empty(&f.note),
        };
        write_document(&st.store, &s.ctx(), &st.cfg.documents, w).await
    };
    let e = match run.await {
        Ok(d) => return Redirect::to(&view_url(&key, &d.path)).into_response(),
        Err(e) => e,
    };
    let saved = match &e {
        Error::Conflict {
            current_revision, ..
        } => Some(*current_revision),
        _ => None,
    };
    let chrome = match Chrome::load(
        &st,
        &s,
        &headers,
        "docs",
        uri.to_string(),
        Some(key.clone()),
    )
    .await
    {
        Ok(c) => c,
        Err(e2) => return UiError::new(e2, false).into_response(),
    };
    let p = EditPage {
        chrome,
        project: key,
        path: f.path,
        content: f.content,
        revision: f.revision.unwrap_or_default(),
        note: f.note.unwrap_or_default(),
        error: Some((message_of(&e), saved)),
    };
    (status_of(&e), page(&p)).into_response()
}

#[derive(Deserialize)]
pub struct RestoreForm {
    path: String,
    rev: i64,
    revision: i64,
}

/// Writes an earlier revision's content as a new revision.
pub async fn restore(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<RestoreForm>,
) -> Response {
    let run = async {
        let project = ProjectKey::parse(&key)?;
        let old = read_document(&st.store, &project, f.path.clone(), Some(f.rev)).await?;
        let w = WriteDoc {
            project,
            path: f.path,
            content: old.content,
            expected_revision: Some(f.revision),
            note: Some(format!("restore of rev {}", f.rev)),
        };
        write_document(&st.store, &s.ctx(), &st.cfg.documents, w).await
    };
    match run.await {
        Ok(d) => Redirect::to(&view_url(&key, &d.path)).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ArchiveForm {
    path: String,
    revision: i64,
}

pub async fn archive(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(key): Path<String>,
    Form(f): Form<ArchiveForm>,
) -> Response {
    let run = async {
        let project = ProjectKey::parse(&key)?;
        let d = DeleteDoc {
            project,
            path: f.path,
            expected_revision: Some(f.revision),
            note: None,
        };
        delete_document(&st.store, &s.ctx(), d).await
    };
    match run.await {
        Ok(_) => Redirect::to(&format!("/p/{key}/docs")).into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
