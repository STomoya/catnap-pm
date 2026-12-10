use rusqlite::{Connection, OptionalExtension, params};

use crate::core::Error;
use crate::core::store::links::{self, LinkRow};
use crate::core::sync::Cursor;

pub(crate) fn repos_to_poll(
    conn: &Connection,
    project: Option<&str>,
) -> Result<Vec<String>, Error> {
    let mut st = conn.prepare(
        "SELECT default_repo FROM projects
          WHERE status <> 'archived' AND default_repo IS NOT NULL AND (?1 IS NULL OR key = ?1)
         UNION
         SELECT l.repo FROM links l
           JOIN tasks t ON t.id = l.task_id
           JOIN projects p ON p.id = t.project_id
          WHERE l.kind IN ('issue', 'pr') AND l.dismissed_at IS NULL AND p.status <> 'archived'
            AND (?1 IS NULL OR p.key = ?1)
         ORDER BY 1",
    )?;
    let rows = st
        .query_map([project], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub(crate) fn is_default_repo(conn: &Connection, repo: &str) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE status <> 'archived' AND default_repo = ?1)",
        [repo],
        |r| r.get(0),
    )?)
}

pub(crate) fn cursor(conn: &Connection, repo: &str) -> Result<Cursor, Error> {
    let c = conn
        .query_row(
            "SELECT repo, etag, last_seen_updated_at, failures, backoff_until, last_polled_at, last_error
               FROM sync_cursors WHERE repo = ?1",
            [repo],
            cursor_row,
        )
        .optional()?;
    Ok(c.unwrap_or(Cursor {
        repo: repo.to_string(),
        etag: None,
        since: None,
        failures: 0,
        backoff_until: None,
        last_polled_at: None,
        last_error: None,
    }))
}

fn cursor_row(r: &rusqlite::Row) -> rusqlite::Result<Cursor> {
    Ok(Cursor {
        repo: r.get(0)?,
        etag: r.get(1)?,
        since: r.get(2)?,
        failures: r.get(3)?,
        backoff_until: r.get(4)?,
        last_polled_at: r.get(5)?,
        last_error: r.get(6)?,
    })
}

pub(crate) fn cursors(conn: &Connection) -> Result<Vec<Cursor>, Error> {
    let mut st = conn.prepare(
        "SELECT repo, etag, last_seen_updated_at, failures, backoff_until, last_polled_at, last_error
           FROM sync_cursors ORDER BY repo",
    )?;
    let rows = st.query_map([], cursor_row)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

pub(crate) fn save_cursor(conn: &Connection, c: &Cursor) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO sync_cursors (repo, etag, last_seen_updated_at, failures, backoff_until, last_polled_at, last_error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (repo) DO UPDATE SET etag = ?2, last_seen_updated_at = ?3, failures = ?4,
           backoff_until = ?5, last_polled_at = ?6, last_error = ?7",
        params![c.repo, c.etag, c.since, c.failures, c.backoff_until, c.last_polled_at, c.last_error],
    )?;
    Ok(())
}

/// The task a key names, if its project is not archived and the task exists and is not archived.
pub(crate) fn live_task(conn: &Connection, project: &str, seq: i64) -> Result<Option<i64>, Error> {
    Ok(conn
        .query_row(
            "SELECT t.id FROM tasks t JOIN projects p ON p.id = t.project_id
              WHERE p.key = ?1 AND p.status <> 'archived' AND t.seq = ?2 AND t.archived_at IS NULL",
            params![project, seq],
            |r| r.get(0),
        )
        .optional()?)
}

/// Every row for one GitHub item, dismissed ones included.
pub(crate) fn item_links(
    conn: &Connection,
    repo: &str,
    kind: &str,
    number: &str,
) -> Result<Vec<LinkRow>, Error> {
    links::by_item(conn, repo, kind, number)
}

pub(crate) fn insert_auto(
    conn: &Connection,
    task_id: i64,
    kind: &str,
    repo: &str,
    external_id: &str,
    source: &str,
) -> Result<Option<i64>, Error> {
    Ok(conn
        .query_row(
            "INSERT INTO links (task_id, kind, repo, external_id, source) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT DO NOTHING RETURNING id",
            params![task_id, kind, repo, external_id, source],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn unsynced(
    conn: &Connection,
    project: Option<&str>,
    include_commits: bool,
) -> Result<Vec<LinkRow>, Error> {
    links::unsynced(conn, project, include_commits)
}
