use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::core::Error;

/// A `tasks` row with its key, project key, and parent key.
#[derive(Clone)]
pub(crate) struct TaskRow {
    pub id: i64,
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
    pub completed_at: Option<String>,
    pub priority: i64,
    pub sort_order: f64,
    pub is_milestone: bool,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub estimate_minutes: Option<i64>,
    pub created_by: &'a str,
}

pub(crate) struct UpdateTask<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub status: &'a str,
    pub priority: i64,
    pub parent_id: Option<i64>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub baseline_start: Option<String>,
    pub baseline_end: Option<String>,
    pub estimate_minutes: Option<i64>,
    pub actual_minutes: i64,
    pub is_milestone: bool,
    pub archived_at: Option<&'a str>,
    pub sort_order: f64,
}

pub(crate) const SELECT: &str =
    "SELECT t.id, t.parent_id, t.key, p.key, pt.key, t.revision, t.title,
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

/// Live tasks of one project, in key order.
pub(crate) fn project_rows(conn: &Connection, project_id: i64) -> Result<Vec<TaskRow>, Error> {
    let mut st = conn.prepare(&format!(
        "{SELECT} WHERE t.project_id = ?1 AND t.archived_at IS NULL ORDER BY t.seq"
    ))?;
    let rows = st.query_map([project_id], row)?;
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
                            is_milestone, start_date, due_date, estimate_minutes, created_by,
                            completed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) RETURNING id",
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
            t.created_by,
            t.completed_at
        ],
        |r| r.get(0),
    )?)
}

/// Writes all updatable columns and bumps the revision, only if it still equals `revision`.
pub(crate) fn update(
    conn: &Connection,
    id: i64,
    revision: i64,
    t: &UpdateTask,
) -> Result<bool, Error> {
    Ok(conn.execute(
        "UPDATE tasks SET title = ?1, body = ?2, status = ?3, priority = ?4, parent_id = ?5,
                start_date = ?6, due_date = ?7, estimate_minutes = ?8, actual_minutes = ?9,
                is_milestone = ?10, archived_at = ?11, sort_order = ?14,
                baseline_start = ?15, baseline_end = ?16, revision = revision + 1
          WHERE id = ?12 AND revision = ?13",
        params![
            t.title,
            t.body,
            t.status,
            t.priority,
            t.parent_id,
            t.start_date,
            t.due_date,
            t.estimate_minutes,
            t.actual_minutes,
            t.is_milestone,
            t.archived_at,
            id,
            revision,
            t.sort_order,
            t.baseline_start,
            t.baseline_end
        ],
    )? == 1)
}

/// Live tasks in one board column, top to bottom: `(id, revision, sort_order)`.
pub(crate) fn column(
    conn: &Connection,
    project: &str,
    status: &str,
) -> Result<Vec<(i64, i64, f64)>, Error> {
    let mut st = conn.prepare(
        "SELECT id, revision, sort_order FROM tasks
          WHERE project_id = (SELECT id FROM projects WHERE key = ?1)
            AND status = ?2 AND archived_at IS NULL
          ORDER BY sort_order, seq",
    )?;
    let rows = st.query_map(params![project, status], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Renumbers one task's position, guarded by the revision read in this transaction.
pub(crate) fn set_sort_order(
    conn: &Connection,
    id: i64,
    revision: i64,
    sort_order: f64,
) -> Result<bool, Error> {
    Ok(conn.execute(
        "UPDATE tasks SET sort_order = ?1, revision = revision + 1 WHERE id = ?2 AND revision = ?3",
        params![sort_order, id, revision],
    )? == 1)
}

/// Moves a task's dates and bumps its revision, guarded by the revision read in this transaction.
pub(crate) fn set_dates(
    conn: &Connection,
    id: i64,
    revision: i64,
    start: Option<String>,
    due: Option<String>,
) -> Result<bool, Error> {
    Ok(conn.execute(
        "UPDATE tasks SET start_date = ?3, due_date = ?4, revision = revision + 1
          WHERE id = ?1 AND revision = ?2",
        params![id, revision, start, due],
    )? == 1)
}

pub(crate) fn set_archived(
    conn: &Connection,
    id: i64,
    archived_at: Option<&str>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE tasks SET archived_at = ?2, revision = revision + 1 WHERE id = ?1",
        params![id, archived_at],
    )?;
    Ok(())
}

/// All subtasks at any depth, in id order.
pub(crate) fn descendant_ids(conn: &Connection, id: i64) -> Result<Vec<i64>, Error> {
    let mut st = conn.prepare(
        "WITH RECURSIVE d(id) AS (
           SELECT id FROM tasks WHERE parent_id = ?1
           UNION SELECT t.id FROM tasks t JOIN d ON t.parent_id = d.id
         ) SELECT id FROM d ORDER BY id",
    )?;
    let rows = st.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn row(r: &Row) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        key: r.get(2)?,
        project: r.get(3)?,
        parent_key: r.get(4)?,
        revision: r.get(5)?,
        title: r.get(6)?,
        body: r.get(7)?,
        status: r.get(8)?,
        priority: r.get(9)?,
        sort_order: r.get(10)?,
        is_milestone: r.get(11)?,
        start_date: r.get(12)?,
        due_date: r.get(13)?,
        baseline_start: r.get(14)?,
        baseline_end: r.get(15)?,
        estimate_minutes: r.get(16)?,
        actual_minutes: r.get(17)?,
        created_by: r.get(18)?,
        created_at: r.get(19)?,
        updated_at: r.get(20)?,
        completed_at: r.get(21)?,
        archived_at: r.get(22)?,
    })
}
