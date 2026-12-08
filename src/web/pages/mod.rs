pub mod home;
pub mod login;

use askama::Template;
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};

use crate::web::error::render_failed;
use crate::web::session::{Session, theme};

/// What the shared header and layout need on every logged-in page.
pub struct Chrome {
    pub csrf: String,
    pub theme: Option<&'static str>,
    /// The active tab: `board`, `list`, `activity`, `docs`, `notes`, `clipboard`, `settings`, `search` or empty.
    pub nav: &'static str,
    /// The current path and query, for the theme form's way back.
    pub back: String,
    /// The project in view, if any (`CAT`), and every active project for the switcher.
    pub project: Option<String>,
    pub projects: Vec<String>,
}

impl Chrome {
    pub fn new(s: &Session, headers: &HeaderMap, nav: &'static str, back: String) -> Chrome {
        Chrome {
            csrf: s.csrf.clone(),
            theme: theme(headers),
            nav,
            back,
            project: None,
            projects: Vec::new(),
        }
    }

    /// The theme the toggle switches to next: system → dark → light → system.
    pub fn next_theme(&self) -> &'static str {
        match self.theme {
            None => "dark",
            Some("dark") => "light",
            _ => "system",
        }
    }

    pub fn theme_label(&self) -> &'static str {
        self.theme.unwrap_or("system")
    }

    pub fn is(&self, tab: &str) -> bool {
        self.nav == tab
    }
}

pub fn page<T: Template>(t: &T) -> Response {
    match t.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => render_failed(e),
    }
}
