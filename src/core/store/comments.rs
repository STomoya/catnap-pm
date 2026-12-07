use rusqlite::{Connection, Row, params};

use crate::core::Error;
use crate::core::tasks::Comment;

pub(crate) fn insert(
    conn: &Connection,
    task_id: i64,
    body: &str,
    author: &str,
) -> Result<Comment, Error> {
    Ok(conn.query_row(
        "INSERT INTO comments (task_id, body, author) VALUES (?1, ?2, ?3)
         RETURNING id, body, author, created_at",
        params![task_id, body, author],
        comment,
    )?)
}

/// Newest first; `before` restricts to comments older than that comment id.
pub(crate) fn list(
    conn: &Connection,
    task_id: i64,
    limit: u32,
    before: Option<i64>,
) -> Result<Vec<Comment>, Error> {
    let mut st = conn.prepare(
        "SELECT id, body, author, created_at FROM comments
          WHERE task_id = ?1 AND (?2 IS NULL OR id < ?2)
          ORDER BY id DESC LIMIT ?3",
    )?;
    let rows = st.query_map(params![task_id, before, limit], comment)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn comment(r: &Row) -> rusqlite::Result<Comment> {
    Ok(Comment {
        id: r.get(0)?,
        body: r.get(1)?,
        author: r.get(2)?,
        created_at: r.get(3)?,
    })
}
