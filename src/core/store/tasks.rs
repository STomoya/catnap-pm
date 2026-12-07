use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::core::Error;

/// A `tasks` row with its key, project key, and parent key.
pub(crate) struct TaskRow {
    pub id: i64,
    pub project_id: i64,
    pub parent_id: Option<i64>,
    pub key: String,
    pub project: String,
    pub parent_key: Option<String>,
    pub revision: i64,
    pub title: String,
    pub body: String,
    pub status: String,
    pub priority: i64,
    pub sort_order: f64,
    pub is_milestone: bool,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub baseline_start: Option<String>,
    pub baseline_end: Option<String>,
    pub estimate_minutes: Option<i64>,
    pub actual_minutes: i64,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub archived_at: Option<String>,
}

pub(crate) struct InsertTask<'a> {
    pub project_id: i64,
    pub seq: i64,
    pub parent_id: Option<i64>,
    pub title: &'a str,
    pub body: &'a str,
    pub status: &'a str,
    pub priority: i64,
    pub sort_order: f64,
    pub is_milestone: bool,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub estimate_minutes: Option<i64>,
    pub created_by: &'a str,
}

const SELECT: &str =
    "SELECT t.id, t.project_id, t.parent_id, t.key, p.key, pt.key, t.revision, t.title,
       t.body, t.status, t.priority, t.sort_order, t.is_milestone, t.start_date, t.due_date,
       t.baseline_start, t.baseline_end, t.estimate_minutes, t.actual_minutes, t.created_by,
       t.created_at, t.updated_at, t.completed_at, t.archived_at
  FROM task_view t
  JOIN projects p ON p.id = t.project_id
  LEFT JOIN task_view pt ON pt.id = t.parent_id";

pub(crate) fn get_by_key(
    conn: &Connection,
    project: &str,
    seq: i64,
) -> Result<Option<TaskRow>, Error> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE p.key = ?1 AND t.seq = ?2"),
            params![project, seq],
            row,
        )
        .optional()?)
}

pub(crate) fn get_by_id(conn: &Connection, id: i64) -> Result<Option<TaskRow>, Error> {
    Ok(conn
        .query_row(&format!("{SELECT} WHERE t.id = ?1"), [id], row)
        .optional()?)
}

/// Direct, non-archived subtasks in board order.
pub(crate) fn children(conn: &Connection, parent_id: i64) -> Result<Vec<TaskRow>, Error> {
    let mut st = conn.prepare(&format!(
        "{SELECT} WHERE t.parent_id = ?1 AND t.archived_at IS NULL ORDER BY t.sort_order, t.seq"
    ))?;
    let rows = st.query_map([parent_id], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `(done, total)` over direct, non-archived, non-cancelled subtasks.
pub(crate) fn progress(conn: &Connection, parent_id: i64) -> Result<(i64, i64), Error> {
    Ok(conn.query_row(
        "SELECT count(*) FILTER (WHERE status = 'done'), count(*) FROM tasks
          WHERE parent_id = ?1 AND archived_at IS NULL AND status <> 'cancelled'",
        [parent_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Allocates the next task number for a project; numbers are never reused.
pub(crate) fn next_seq(conn: &Connection, project_id: i64) -> Result<i64, Error> {
    Ok(conn.query_row(
        "UPDATE projects SET next_seq = next_seq + 1 WHERE id = ?1 RETURNING next_seq - 1",
        [project_id],
        |r| r.get(0),
    )?)
}

pub(crate) fn max_sort_order(conn: &Connection, project_id: i64) -> Result<f64, Error> {
    Ok(conn.query_row(
        "SELECT coalesce(max(sort_order), 0) FROM tasks WHERE project_id = ?1",
        [project_id],
        |r| r.get(0),
    )?)
}

pub(crate) fn insert(conn: &Connection, t: &InsertTask) -> Result<i64, Error> {
    Ok(conn.query_row(
        "INSERT INTO tasks (project_id, seq, parent_id, title, body, status, priority, sort_order,
                            is_milestone, start_date, due_date, estimate_minutes, created_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) RETURNING id",
        params![
            t.project_id,
            t.seq,
            t.parent_id,
            t.title,
            t.body,
            t.status,
            t.priority,
            t.sort_order,
            t.is_milestone,
            t.start_date,
            t.due_date,
            t.estimate_minutes,
            t.created_by
        ],
        |r| r.get(0),
    )?)
}

fn row(r: &Row) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: r.get(0)?,
        project_id: r.get(1)?,
        parent_id: r.get(2)?,
        key: r.get(3)?,
        project: r.get(4)?,
        parent_key: r.get(5)?,
        revision: r.get(6)?,
        title: r.get(7)?,
        body: r.get(8)?,
        status: r.get(9)?,
        priority: r.get(10)?,
        sort_order: r.get(11)?,
        is_milestone: r.get(12)?,
        start_date: r.get(13)?,
        due_date: r.get(14)?,
        baseline_start: r.get(15)?,
        baseline_end: r.get(16)?,
        estimate_minutes: r.get(17)?,
        actual_minutes: r.get(18)?,
        created_by: r.get(19)?,
        created_at: r.get(20)?,
        updated_at: r.get(21)?,
        completed_at: r.get(22)?,
        archived_at: r.get(23)?,
    })
}
