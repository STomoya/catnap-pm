pub mod activity;
pub mod board;
pub mod calendar;

/// Browsers submit textarea line breaks as CRLF; stored text keeps the LF that agents write.
pub fn from_textarea(text: &str) -> String {
    text.replace("\r\n", "\n")
}
pub mod clipboard;
pub mod docs;
pub mod gantt;
pub mod licenses;
pub mod list;
pub mod login;
pub mod notes;
pub mod projects;
pub mod search;
pub mod settings;
pub mod sync;
pub mod task;
pub mod today;

use askama::Template;
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};

use crate::core::Error;
use crate::core::projects::{ProjectStatus, list_projects};
use crate::core::types::Status;
use crate::web::AppState;
use crate::web::error::render_failed;
use crate::web::session::{Session, theme};

/// What the shared header and layout need on every logged-in page.
pub struct Chrome {
    pub csrf: String,
    pub theme: Option<&'static str>,
    /// The active tab: `board`, `list`, `calendar`, `gantt`, `today`, `activity`, `docs`, `notes`, `clipboard`, `settings`, `search`, `projects` or empty.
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

    /// The header with the project switcher filled in.
    pub async fn load(
        st: &AppState,
        s: &Session,
        headers: &HeaderMap,
        nav: &'static str,
        back: String,
        project: Option<String>,
    ) -> Result<Chrome, Error> {
        let mut c = Chrome::new(s, headers, nav, back);
        c.projects = list_projects(&st.store, ProjectStatus::Active)
            .await?
            .into_iter()
            .map(|p| p.key)
            .collect();
        c.project = project;
        Ok(c)
    }

    /// Keeps a project's header on a global page; the key comes from the query, so only an active project counts.
    pub fn keep(&mut self, project: Option<String>) {
        self.project = project.filter(|p| self.projects.contains(p));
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

/// Status as glyph + word, so it never depends on colour alone.
pub fn status_label(s: Status) -> &'static str {
    match s {
        Status::Backlog => "· BACKLOG",
        Status::Todo => "○ TODO",
        Status::Doing => "◐ DOING",
        Status::Blocked => "■ BLOCKED",
        Status::Done => "● DONE",
        Status::Cancelled => "× CANCELLED",
    }
}

pub const STATUSES: [Status; 6] = [
    Status::Backlog,
    Status::Todo,
    Status::Doing,
    Status::Blocked,
    Status::Done,
    Status::Cancelled,
];

/// Treats an empty form field as absent.
pub fn non_empty(s: &Option<String>) -> Option<String> {
    s.as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}
