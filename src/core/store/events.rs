use rusqlite::{Connection, params};

use crate::core::Error;

pub(crate) struct NewEvent<'a> {
    pub entity_type: &'a str,
    pub entity_id: i64,
    pub action: &'a str,
    pub actor: &'a str,
    pub diff: Option<String>,
    pub note: Option<&'a str>,
}

pub(crate) fn insert(conn: &Connection, e: &NewEvent, tx_id: Option<i64>) -> Result<i64, Error> {
    let id: i64 = conn.query_row(
        "INSERT INTO events (entity_type, entity_id, action, actor, diff, note, tx_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING id",
        params![
            e.entity_type,
            e.entity_id,
            e.action,
            e.actor,
            e.diff,
            e.note,
            tx_id
        ],
        |r| r.get(0),
    )?;
    if tx_id.is_none() {
        conn.execute("UPDATE events SET tx_id = id WHERE id = ?1", [id])?;
    }
    Ok(id)
}

/// One `events` row with a readable key for its entity.
pub(crate) struct Row {
    pub id: i64,
    pub tx_id: Option<i64>,
    pub entity_type: String,
    pub entity_id: i64,
    pub entity_key: Option<String>,
    pub action: String,
    pub actor: String,
    pub diff: Option<String>,
    pub note: Option<String>,
    pub at: String,
}

const SELECT: &str = "SELECT e.id, e.tx_id, e.entity_type, e.entity_id,
       CASE e.entity_type
         WHEN 'task' THEN (SELECT p.key || '-' || t.seq FROM tasks t JOIN projects p ON p.id = t.project_id WHERE t.id = e.entity_id)
         WHEN 'comment' THEN (SELECT p.key || '-' || t.seq FROM comments c JOIN tasks t ON t.id = c.task_id JOIN projects p ON p.id = t.project_id WHERE c.id = e.entity_id)
         WHEN 'document' THEN (SELECT p.key || ':' || d.path FROM documents d JOIN projects p ON p.id = d.project_id WHERE d.id = e.entity_id)
         WHEN 'project' THEN (SELECT p.key FROM projects p WHERE p.id = e.entity_id)
       END,
       e.action, e.actor, e.diff, e.note, e.at
  FROM events e";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        tx_id: r.get(1)?,
        entity_type: r.get(2)?,
        entity_id: r.get(3)?,
        entity_key: r.get(4)?,
        action: r.get(5)?,
        actor: r.get(6)?,
        diff: r.get(7)?,
        note: r.get(8)?,
        at: r.get(9)?,
    })
}

/// Newest first; `task_id` limits to that task's own events.
pub(crate) fn list(
    conn: &Connection,
    actor: Option<&str>,
    task_id: Option<i64>,
    before_id: Option<i64>,
    limit: u32,
) -> Result<Vec<Row>, Error> {
    let sql = format!(
        "{SELECT} WHERE (?1 IS NULL OR e.actor = ?1)
           AND (?2 IS NULL OR (e.entity_type = 'task' AND e.entity_id = ?2))
           AND (?3 IS NULL OR e.id < ?3)
         ORDER BY e.id DESC LIMIT ?4"
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params![actor, task_id, before_id, limit], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn get(conn: &Connection, id: i64) -> Result<Option<Row>, Error> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(&format!("{SELECT} WHERE e.id = ?1"), [id], row)
        .optional()?)
}

/// Every event written by one transaction, oldest first.
pub(crate) fn in_tx(conn: &Connection, tx_id: i64) -> Result<Vec<Row>, Error> {
    let mut st = conn.prepare(&format!("{SELECT} WHERE e.tx_id = ?1 ORDER BY e.id"))?;
    let rows = st.query_map([tx_id], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}
