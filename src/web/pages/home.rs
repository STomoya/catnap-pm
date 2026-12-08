use askama::Template;
use axum::http::HeaderMap;
use axum::http::Uri;
use axum::response::Response;

use crate::web::pages::{Chrome, page};
use crate::web::session::Session;

#[derive(Template)]
#[template(path = "home.html")]
struct Home {
    chrome: Chrome,
}

pub async fn home(s: Session, headers: HeaderMap, uri: Uri) -> Response {
    page(&Home {
        chrome: Chrome::new(&s, &headers, "", uri.to_string()),
    })
}
