use rusqlite::{Connection, params};

use crate::core::Error;
use crate::core::search::Kind;

/// One FTS hit before conversion; `score` is bm25 (lower is better).
pub(crate) struct HitRow {
    pub project: String,
    pub task: Option<String>,
    pub comment_id: Option<i64>,
    pub path: Option<String>,
    pub title: Option<String>,
    pub snippet: String,
    pub score: f64,
}

// ?1 = FTS query, ?2 = project key or NULL, ?3 = include archived, ?4 = limit.
const TASKS: &str = "SELECT p.key, t.key, NULL, NULL, t.title,
       snippet(tasks_fts, -1, '[', ']', '…', 12), bm25(tasks_fts)
  FROM tasks_fts JOIN task_view t ON t.id = tasks_fts.rowid JOIN projects p ON p.id = t.project_id
 WHERE tasks_fts MATCH ?1 AND (?2 IS NULL OR p.key = ?2) AND (?3 OR t.archived_at IS NULL)
 ORDER BY bm25(tasks_fts) LIMIT ?4";

const COMMENTS: &str = "SELECT p.key, t.key, c.id, NULL, t.title,
       snippet(comments_fts, 0, '[', ']', '…', 12), bm25(comments_fts)
  FROM comments_fts JOIN comments c ON c.id = comments_fts.rowid
  JOIN task_view t ON t.id = c.task_id JOIN projects p ON p.id = t.project_id
 WHERE comments_fts MATCH ?1 AND (?2 IS NULL OR p.key = ?2) AND (?3 OR t.archived_at IS NULL)
 ORDER BY bm25(comments_fts) LIMIT ?4";

const DOCUMENTS: &str = "SELECT p.key, NULL, NULL, d.path, NULL,
       snippet(documents_fts, -1, '[', ']', '…', 12), bm25(documents_fts)
  FROM documents_fts JOIN documents d ON d.id = documents_fts.rowid
  JOIN projects p ON p.id = d.project_id
 WHERE documents_fts MATCH ?1 AND (?2 IS NULL OR p.key = ?2) AND (?3 OR d.archived_at IS NULL)
 ORDER BY bm25(documents_fts) LIMIT ?4";

pub(crate) fn hits(
    conn: &Connection,
    kind: Kind,
    q: &str,
    project: Option<&str>,
    include_archived: bool,
    limit: u32,
) -> Result<Vec<HitRow>, Error> {
    let sql = match kind {
        Kind::Task => TASKS,
        Kind::Comment => COMMENTS,
        Kind::Document => DOCUMENTS,
    };
    let mut st = conn.prepare(sql)?;
    let rows = st.query_map(params![q, project, include_archived, limit], |r| {
        Ok(HitRow {
            project: r.get(0)?,
            task: r.get(1)?,
            comment_id: r.get(2)?,
            path: r.get(3)?,
            title: r.get(4)?,
            snippet: r.get(5)?,
            score: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
