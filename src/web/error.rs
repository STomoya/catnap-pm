use askama::Template;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::core::Error;

/// A core error shown to the browser: a fragment in the page's flash area for htmx, a full page otherwise.
pub struct UiError {
    pub err: Error,
    pub hx: bool,
}

impl UiError {
    pub fn new(err: Error, hx: bool) -> UiError {
        UiError { err, hx }
    }
}

#[derive(Template)]
#[template(path = "_error.html")]
struct Fragment<'a> {
    message: &'a str,
    detail: Option<String>,
}

#[derive(Template)]
#[template(path = "error.html")]
struct FullPage<'a> {
    status: u16,
    message: &'a str,
    detail: Option<String>,
}

pub fn status_of(e: &Error) -> StatusCode {
    match e {
        Error::NotFound(_) => StatusCode::NOT_FOUND,
        Error::Validation(_) | Error::Cycle(_) | Error::SecretSuspected { .. } => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        Error::Conflict { .. } | Error::IdempotencyKeyReused => StatusCode::CONFLICT,
        Error::Forbidden => StatusCode::FORBIDDEN,
        Error::RateLimited { .. } | Error::LoopDetected | Error::RepeatedErrors => {
            StatusCode::TOO_MANY_REQUESTS
        }
        Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The message a person sees; internal details stay in the log.
pub fn message_of(e: &Error) -> String {
    match e {
        Error::Conflict { .. } => "This task changed elsewhere. Nothing was saved.".into(),
        Error::Internal(detail) => {
            tracing::error!("internal error: {detail}");
            "Something went wrong on the server. Nothing was saved.".into()
        }
        other => other.to_string(),
    }
}

fn detail_of(e: &Error) -> Option<String> {
    let Error::Conflict {
        current_revision,
        current,
        ..
    } = e
    else {
        return None;
    };
    let title = current
        .get("title")
        .or_else(|| current.get("path"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    Some(format!("Current version: rev {current_revision} {title}"))
}

impl IntoResponse for UiError {
    fn into_response(self) -> Response {
        let status = status_of(&self.err);
        let message = message_of(&self.err);
        let detail = detail_of(&self.err);
        if self.hx {
            let body = Fragment {
                message: &message,
                detail,
            }
            .render();
            return match body {
                // htmx swaps 409 and 422 (see the htmx-config meta); every error lands in the flash area.
                Ok(b) => (
                    status,
                    [("hx-retarget", "#flash"), ("hx-reswap", "innerHTML")],
                    Html(b),
                )
                    .into_response(),
                Err(e) => render_failed(e),
            };
        }
        match (FullPage {
            status: status.as_u16(),
            message: &message,
            detail,
        })
        .render()
        {
            Ok(b) => (status, Html(b)).into_response(),
            Err(e) => render_failed(e),
        }
    }
}

pub fn render_failed(e: askama::Error) -> Response {
    tracing::error!("template rendering failed: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "template error").into_response()
}

impl From<Error> for UiError {
    fn from(err: Error) -> UiError {
        UiError { err, hx: false }
    }
}

/// A core error as the JSON body the notes and clipboard scripts read: `{error, message, ...}`.
/// `conflict` adds `current_revision` and `current`; `secret_suspected` adds `patterns` (names, never the text).
pub fn json_error(e: Error) -> Response {
    let status = status_of(&e);
    let mut body = serde_json::json!({ "error": e.code(), "message": message_of(&e) });
    match &e {
        Error::Conflict {
            current_revision,
            current,
            ..
        } => {
            body["message"] = "This changed elsewhere. Nothing was saved.".into();
            body["current_revision"] = (*current_revision).into();
            body["current"] = current.clone();
        }
        Error::SecretSuspected { patterns } => body["patterns"] = serde_json::json!(patterns),
        _ => {}
    }
    (status, axum::Json(body)).into_response()
}
