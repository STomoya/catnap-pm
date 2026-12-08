use askama::Template;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::core::Error;
use crate::core::search::{Kind, SearchHit, SearchQuery, search};
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::{Chrome, non_empty, page};
use crate::web::session::{Session, pct};

#[derive(Deserialize)]
pub struct SearchForm {
    q: Option<String>,
}

pub struct Hit {
    pub kind: &'static str,
    pub href: String,
    pub label: String,
    pub snippet: String,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    chrome: Chrome,
    q: String,
    hits: Vec<Hit>,
}

pub async fn search_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Query(f): Query<SearchForm>,
) -> Response {
    let run = async {
        let q = non_empty(&f.q).unwrap_or_default();
        let hits = if q.is_empty() {
            Vec::new()
        } else {
            let query = SearchQuery {
                query: q.clone(),
                project: None,
                include_archived: false,
                limit: 50,
                kinds: Vec::new(),
            };
            search(&st.store, query)
                .await?
                .into_iter()
                .map(hit)
                .collect()
        };
        let chrome = Chrome::load(&st, &s, &headers, "search", uri.to_string(), None).await?;
        Ok::<_, Error>(SearchPage { chrome, q, hits })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

fn hit(h: SearchHit) -> Hit {
    let task = h.task.clone().unwrap_or_default();
    let (kind, href, label) = match h.kind {
        Kind::Task => (
            "task",
            format!("/t/{task}"),
            format!("{task} {}", h.title.unwrap_or_default()),
        ),
        Kind::Comment => ("comment", format!("/t/{task}"), format!("{task} comment")),
        Kind::Document => {
            let path = h.path.unwrap_or_default();
            (
                "doc",
                format!("/p/{}/docs?path={}", h.project, pct(&path)),
                format!("{} {path}", h.project),
            )
        }
    };
    Hit {
        kind,
        href,
        label,
        snippet: h.snippet,
    }
}
