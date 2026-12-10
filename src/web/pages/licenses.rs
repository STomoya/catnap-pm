use std::sync::OnceLock;

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};

use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::markdown;
use crate::web::pages::{Chrome, page};
use crate::web::session::Session;

const NOTICES: &str = include_str!("../../../THIRD_PARTY.md");

#[derive(Template)]
#[template(path = "licenses.html")]
struct LicensesPage {
    chrome: Chrome,
    html: &'static str,
}

fn notices_html() -> &'static str {
    static HTML: OnceLock<String> = OnceLock::new();
    HTML.get_or_init(|| {
        let src: String = NOTICES
            .lines()
            .filter(|l| !l.starts_with("<!-- crates:"))
            .flat_map(|l| [l, "\n"])
            .collect();
        markdown::render(&src)
    })
}

pub async fn licenses(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    match Chrome::load(&st, &s, &headers, "settings", uri.to_string(), None).await {
        Ok(chrome) => page(&LicensesPage {
            chrome,
            html: notices_html(),
        }),
        Err(e) => UiError::new(e, false).into_response(),
    }
}
