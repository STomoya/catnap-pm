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

pub(crate) fn set_external_id(conn: &Connection, id: i64, external_id: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE links SET external_id = ?2 WHERE id = ?1",
        params![id, external_id],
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

pub(crate) fn by_item(
    conn: &Connection,
    repo: &str,
    kind: &str,
    external_id: &str,
) -> Result<Vec<LinkRow>, Error> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM links l WHERE l.provider = 'github' AND l.repo = ?1 AND l.kind = ?2
           AND l.external_id = ?3 ORDER BY l.id"
    ))?;
    let rows = st
        .query_map(params![repo, kind, external_id], row)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// Visible issue/PR links (and commit links when asked) that have never been fetched, or every commit link.
pub(crate) fn unsynced(
    conn: &Connection,
    project: Option<&str>,
    include_commits: bool,
) -> Result<Vec<LinkRow>, Error> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM links l JOIN tasks t ON t.id = l.task_id JOIN projects p ON p.id = t.project_id
          WHERE l.dismissed_at IS NULL AND l.kind <> 'url' AND p.status <> 'archived' AND (?1 IS NULL OR p.key = ?1)
            AND (l.synced_at IS NULL OR (?2 AND l.kind = 'commit'))
          ORDER BY l.id"
    ))?;
    let rows = st
        .query_map(params![project, include_commits], row)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// States of a task's visible issue/PR links, for the auto-complete rule.
pub(crate) fn states_of_task(
    conn: &Connection,
    task_id: i64,
) -> Result<Vec<(String, Option<String>)>, Error> {
    let mut st = conn.prepare(
        "SELECT kind, external_state FROM links
          WHERE task_id = ?1 AND dismissed_at IS NULL AND kind IN ('issue', 'pr')",
    )?;
    let rows = st
        .query_map([task_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}
