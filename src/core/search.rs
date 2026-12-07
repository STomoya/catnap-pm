use serde::{Deserialize, Serialize};

use crate::core::Error;
use crate::core::store::search::{self as fts_search, HitRow};
use crate::core::store::{Store, fts};
use crate::core::types::ProjectKey;

const MAX_LIMIT: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Task,
    Comment,
    Document,
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub query: String,
    pub project: Option<ProjectKey>,
    pub include_archived: bool,
    pub limit: u32,
    /// Empty means every kind.
    pub kinds: Vec<Kind>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub kind: Kind,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub snippet: String,
}

/// Full-text search over tasks, comments and documents, merged by bm25 score (Decision 16).
pub async fn search(store: &Store, q: SearchQuery) -> Result<Vec<SearchHit>, Error> {
    if q.query.trim().is_empty() {
        return Err(Error::Validation("query must not be empty".into()));
    }
    if !(1..=MAX_LIMIT).contains(&q.limit) {
        return Err(Error::Validation(format!("limit must be 1 to {MAX_LIMIT}")));
    }
    let kinds = if q.kinds.is_empty() {
        vec![Kind::Task, Kind::Comment, Kind::Document]
    } else {
        q.kinds.clone()
    };
    store
        .read(move |c| {
            let project = q.project.as_ref().map(|p| p.as_str().to_string());
            let mut scored = fts::match_with_fallback(&q.query, |text| {
                let mut all = Vec::new();
                for &kind in &kinds {
                    let rows = fts_search::hits(
                        c,
                        kind,
                        text,
                        project.as_deref(),
                        q.include_archived,
                        q.limit,
                    )?;
                    all.extend(rows.into_iter().map(|r| (kind, r)));
                }
                Ok(all)
            })?;
            scored.sort_by(|a, b| a.1.score.total_cmp(&b.1.score));
            scored.truncate(q.limit as usize);
            Ok(scored.into_iter().map(|(kind, r)| hit(kind, r)).collect())
        })
        .await
}

fn hit(kind: Kind, r: HitRow) -> SearchHit {
    SearchHit {
        kind,
        project: r.project,
        task: r.task,
        comment_id: r.comment_id,
        path: r.path,
        title: r.title,
        snippet: r.snippet,
    }
}
