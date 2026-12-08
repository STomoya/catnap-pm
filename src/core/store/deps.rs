use rusqlite::{Connection, OptionalExtension, params};

use crate::core::Error;

/// Every edge as `(task_id, depends_on_id)`.
pub(crate) fn all_edges(conn: &Connection) -> Result<Vec<(i64, i64)>, Error> {
    let mut st = conn.prepare("SELECT task_id, depends_on_id FROM dependencies")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The edge's type and lag, if it exists.
pub(crate) fn get(
    conn: &Connection,
    task_id: i64,
    dep_id: i64,
) -> Result<Option<(String, i64)>, Error> {
    Ok(conn
        .query_row(
            "SELECT type, lag_days FROM dependencies WHERE task_id = ?1 AND depends_on_id = ?2",
            [task_id, dep_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn upsert(
    conn: &Connection,
    task_id: i64,
    dep_id: i64,
    dep_type: &str,
    lag: i64,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO dependencies (task_id, depends_on_id, type, lag_days) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (task_id, depends_on_id) DO UPDATE SET type = excluded.type, lag_days = excluded.lag_days",
        params![task_id, dep_id, dep_type, lag],
    )?;
    Ok(())
}

pub(crate) fn delete(conn: &Connection, task_id: i64, dep_id: i64) -> Result<bool, Error> {
    Ok(conn.execute(
        "DELETE FROM dependencies WHERE task_id = ?1 AND depends_on_id = ?2",
        [task_id, dep_id],
    )? > 0)
}

/// One edge seen from a task: the other task and the edge's type and lag.
pub(crate) struct LinkRow {
    pub key: String,
    pub title: String,
    pub status: String,
    pub dep_type: String,
    pub lag_days: i64,
}

/// `(depends_on, dependents)` of a task, each sorted by key.
pub(crate) fn links(
    conn: &Connection,
    task_id: i64,
) -> Result<(Vec<LinkRow>, Vec<LinkRow>), Error> {
    let q = |sql: &str| -> Result<Vec<LinkRow>, Error> {
        let mut st = conn.prepare(sql)?;
        let rows = st.query_map([task_id], |r| {
            Ok(LinkRow {
                key: r.get(0)?,
                title: r.get(1)?,
                status: r.get(2)?,
                dep_type: r.get(3)?,
                lag_days: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    };
    let preds = q("SELECT t.key, t.title, t.status, d.type, d.lag_days
         FROM dependencies d JOIN task_view t ON t.id = d.depends_on_id JOIN projects p ON p.id = t.project_id
        WHERE d.task_id = ?1 ORDER BY p.key, t.seq")?;
    let succs = q("SELECT t.key, t.title, t.status, d.type, d.lag_days
         FROM dependencies d JOIN task_view t ON t.id = d.task_id JOIN projects p ON p.id = t.project_id
        WHERE d.depends_on_id = ?1 ORDER BY p.key, t.seq")?;
    Ok((preds, succs))
}

/// A task that has at least one edge, as date shifting reads it.
pub(crate) struct DatedRow {
    pub id: i64,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub status: String,
    pub archived: bool,
}

/// `(task_id, depends_on_id, type, lag_days)`.
pub(crate) type EdgeRow = (i64, i64, String, i64);

/// Every task with an edge, and every edge.
pub(crate) fn shift_inputs(conn: &Connection) -> Result<(Vec<DatedRow>, Vec<EdgeRow>), Error> {
    let mut st = conn.prepare(
        "SELECT id, start_date, due_date, status, archived_at IS NOT NULL FROM tasks
          WHERE id IN (SELECT task_id FROM dependencies UNION SELECT depends_on_id FROM dependencies)",
    )?;
    let tasks = st
        .query_map([], |r| {
            Ok(DatedRow {
                id: r.get(0)?,
                start_date: r.get(1)?,
                due_date: r.get(2)?,
                status: r.get(3)?,
                archived: r.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut st = conn.prepare("SELECT task_id, depends_on_id, type, lag_days FROM dependencies")?;
    let edges = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    Ok((tasks, edges))
}

/// Some edge between a task in `a` and a task in `b`, in either direction, as `(task_id, depends_on_id)`.
pub(crate) fn edge_between(
    conn: &Connection,
    a: &[i64],
    b: &[i64],
) -> Result<Option<(i64, i64)>, Error> {
    let to_json =
        |ids: &[i64]| serde_json::to_string(ids).map_err(|e| Error::Internal(e.to_string()));
    Ok(conn
        .query_row(
            "SELECT task_id, depends_on_id FROM dependencies
              WHERE (task_id IN (SELECT value FROM json_each(?1)) AND depends_on_id IN (SELECT value FROM json_each(?2)))
                 OR (task_id IN (SELECT value FROM json_each(?2)) AND depends_on_id IN (SELECT value FROM json_each(?1)))
              LIMIT 1",
            params![to_json(a)?, to_json(b)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}
