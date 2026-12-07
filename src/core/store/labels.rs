use rusqlite::{Connection, params};

use crate::core::Error;

/// Returns the label's id and stored spelling, creating it if no label matches case-insensitively.
pub(crate) fn ensure(conn: &Connection, name: &str) -> Result<(i64, String), Error> {
    conn.execute(
        "INSERT INTO labels (name) VALUES (?1) ON CONFLICT DO NOTHING",
        [name],
    )?;
    Ok(
        conn.query_row("SELECT id, name FROM labels WHERE name = ?1", [name], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?,
    )
}

pub(crate) fn find(conn: &Connection, name: &str) -> Result<Option<(i64, String)>, Error> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row("SELECT id, name FROM labels WHERE name = ?1", [name], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?)
}

/// Returns true when the label was newly attached.
pub(crate) fn attach(conn: &Connection, task_id: i64, label_id: i64) -> Result<bool, Error> {
    Ok(conn.execute(
        "INSERT OR IGNORE INTO task_labels (task_id, label_id) VALUES (?1, ?2)",
        params![task_id, label_id],
    )? == 1)
}

/// Returns true when the label was attached and is now removed.
pub(crate) fn detach(conn: &Connection, task_id: i64, label_id: i64) -> Result<bool, Error> {
    Ok(conn.execute(
        "DELETE FROM task_labels WHERE task_id = ?1 AND label_id = ?2",
        params![task_id, label_id],
    )? == 1)
}

pub(crate) fn for_task(conn: &Connection, task_id: i64) -> Result<Vec<String>, Error> {
    let mut st = conn.prepare(
        "SELECT l.name FROM task_labels tl JOIN labels l ON l.id = tl.label_id
          WHERE tl.task_id = ?1 ORDER BY l.name COLLATE NOCASE",
    )?;
    let rows = st.query_map([task_id], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}
