use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::core::Error;

const COLS: &str = "l.id, l.task_id, l.kind, l.repo, l.external_id, l.url, l.external_title,
       l.external_state, l.etag, l.synced_at, l.source, l.dismissed_at";

#[derive(Debug, Clone)]
pub(crate) struct LinkRow {
    pub id: i64,
    pub task_id: i64,
    pub kind: String,
    pub repo: String,
    pub external_id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub etag: Option<String>,
    pub synced_at: Option<String>,
    pub source: String,
    pub dismissed_at: Option<String>,
}

fn row(r: &Row) -> rusqlite::Result<LinkRow> {
    Ok(LinkRow {
        id: r.get(0)?,
        task_id: r.get(1)?,
        kind: r.get(2)?,
        repo: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        external_id: r.get(4)?,
        url: r.get(5)?,
        title: r.get(6)?,
        state: r.get(7)?,
        etag: r.get(8)?,
        synced_at: r.get(9)?,
        source: r.get(10)?,
        dismissed_at: r.get(11)?,
    })
}

pub(crate) fn get(conn: &Connection, id: i64) -> Result<Option<LinkRow>, Error> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM links l WHERE l.id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

pub(crate) fn find(
    conn: &Connection,
    task_id: i64,
    kind: &str,
    repo: &str,
    external_id: &str,
) -> Result<Option<LinkRow>, Error> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {COLS} FROM links l WHERE l.task_id = ?1 AND l.provider = 'github'
                   AND l.kind = ?2 AND l.repo = ?3 AND l.external_id = ?4"
            ),
            params![task_id, kind, repo, external_id],
            row,
        )
        .optional()?)
}

/// Visible links of a task (dismissed auto links are hidden), oldest first.
pub(crate) fn by_task(conn: &Connection, task_id: i64) -> Result<Vec<LinkRow>, Error> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM links l WHERE l.task_id = ?1 AND l.dismissed_at IS NULL ORDER BY l.id"
    ))?;
    let rows = st.query_map([task_id], row)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

pub(crate) fn insert(
    conn: &Connection,
    task_id: i64,
    kind: &str,
    repo: &str,
    external_id: &str,
    source: &str,
) -> Result<i64, Error> {
    Ok(conn.query_row(
        "INSERT INTO links (task_id, kind, repo, external_id, source)
         VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
        params![task_id, kind, repo, external_id, source],
        |r| r.get(0),
    )?)
}

pub(crate) fn make_manual(conn: &Connection, id: i64) -> Result<(), Error> {
    conn.execute(
        "UPDATE links SET source = 'manual', dismissed_at = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

pub(crate) struct Mirror<'a> {
    pub url: &'a str,
    pub title: &'a str,
    pub state: Option<&'a str>,
    pub etag: Option<&'a str>,
}

pub(crate) fn set_mirror(conn: &Connection, id: i64, m: &Mirror) -> Result<(), Error> {
    conn.execute(
        "UPDATE links SET url = ?2, external_title = ?3, external_state = ?4, etag = ?5,
                synced_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
          WHERE id = ?1",
        params![id, m.url, m.title, m.state, m.etag],
    )?;
    Ok(())
}

pub(crate) fn delete(conn: &Connection, id: i64) -> Result<(), Error> {
    conn.execute("DELETE FROM links WHERE id = ?1", [id])?;
    Ok(())
}

pub(crate) fn dismiss(conn: &Connection, id: i64) -> Result<String, Error> {
    Ok(conn.query_row(
        "UPDATE links SET dismissed_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?1
         RETURNING dismissed_at",
        [id],
        |r| r.get(0),
    )?)
}
