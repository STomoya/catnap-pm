use std::collections::HashSet;

use rusqlite::Connection;

use crate::core::Error;
use crate::core::store::filter::UNSATISFIED_DEPS;
use crate::core::store::tasks::{self, SELECT, TaskRow};

/// Open (todo, doing, blocked), non-archived tasks of one project, or of every non-archived project when `project_id` is `None`.
pub(crate) fn scope(conn: &Connection, project_id: Option<i64>) -> Result<Vec<TaskRow>, Error> {
    let sql = format!(
        "{SELECT} WHERE t.archived_at IS NULL AND t.status IN ('todo', 'doing', 'blocked')
           AND CASE WHEN ?1 IS NULL THEN p.status <> 'archived' ELSE p.id = ?1 END"
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map([project_id], tasks::row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Ids of tasks with an unsatisfied starting edge (spec 5.2), using the filter compiler's definition.
pub(crate) fn blocked_by_deps(conn: &Connection) -> Result<HashSet<i64>, Error> {
    let mut st = conn.prepare(&format!(
        "SELECT t.id FROM tasks t WHERE {UNSATISFIED_DEPS}"
    ))?;
    let rows = st.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// An edge with its predecessor's key, dates and archive state.
pub(crate) struct EdgeDetail {
    pub task_id: i64,
    pub dep_id: i64,
    pub dep_key: String,
    pub dep_type: String,
    pub lag_days: i64,
    pub pred_start: Option<String>,
    pub pred_due: Option<String>,
    pub pred_archived: bool,
}

pub(crate) fn edges(conn: &Connection) -> Result<Vec<EdgeDetail>, Error> {
    let mut st = conn.prepare(
        "SELECT d.task_id, d.depends_on_id, pt.key, d.type, d.lag_days,
                pt.start_date, pt.due_date, pt.archived_at IS NOT NULL
           FROM dependencies d JOIN task_view pt ON pt.id = d.depends_on_id",
    )?;
    let rows = st.query_map([], |r| {
        Ok(EdgeDetail {
            task_id: r.get(0)?,
            dep_id: r.get(1)?,
            dep_key: r.get(2)?,
            dep_type: r.get(3)?,
            lag_days: r.get(4)?,
            pred_start: r.get(5)?,
            pred_due: r.get(6)?,
            pred_archived: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
