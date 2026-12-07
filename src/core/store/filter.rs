use jiff::civil::Date;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params_from_iter};

use crate::core::Error;
use crate::core::store::tasks::{self, TaskRow};
use crate::core::task_list::{Sort, TaskFilter};

/// A decoded pagination cursor: the last row's sort value and id.
#[derive(Debug, Clone)]
pub(crate) struct CursorPos {
    pub v: SqlValue,
    pub id: i64,
}

const DEFAULT_STATUSES: [&str; 3] = ["todo", "doing", "blocked"];
const NO_DATE: &str = "9999-12-31";

// Spec 5.2: a starting edge is unsatisfied while its predecessor is not finished (finish_to_start)
// or not started (start_to_start). finish_to_finish and start_to_finish never block.
pub(crate) const UNSATISFIED_DEPS: &str =
    "EXISTS (SELECT 1 FROM dependencies d JOIN tasks pr ON pr.id = d.depends_on_id
     WHERE d.task_id = t.id AND (
       (d.type = 'finish_to_start' AND pr.status NOT IN ('done','cancelled'))
       OR (d.type = 'start_to_start' AND pr.status NOT IN ('doing','done','cancelled'))))";

/// The sort key expression and whether it ascends. The cursor stores this expression's value.
pub(crate) fn sort_key(sort: Sort) -> (&'static str, bool) {
    match sort {
        Sort::Priority => ("t.priority", true),
        Sort::DueDate => ("coalesce(t.due_date, '9999-12-31')", true),
        Sort::StartDate => ("coalesce(t.start_date, '9999-12-31')", true),
        Sort::UpdatedAt => ("t.updated_at", false),
        Sort::CreatedAt => ("t.created_at", false),
        Sort::Manual => ("t.sort_order", true),
    }
}

/// The cursor value of a row under `sort`, matching `sort_key`'s expression.
pub(crate) fn sort_value(sort: Sort, r: &TaskRow) -> SqlValue {
    let or_none = |d: &Option<String>| SqlValue::Text(d.clone().unwrap_or_else(|| NO_DATE.into()));
    match sort {
        Sort::Priority => SqlValue::Integer(r.priority),
        Sort::DueDate => or_none(&r.due_date),
        Sort::StartDate => or_none(&r.start_date),
        Sort::UpdatedAt => SqlValue::Text(r.updated_at.clone()),
        Sort::CreatedAt => SqlValue::Text(r.created_at.clone()),
        Sort::Manual => SqlValue::Real(r.sort_order),
    }
}

/// Compiles a validated filter into SQL built only from the constant fragments in this file.
/// Every user-supplied value is a bound parameter.
pub(crate) fn compile(
    f: &TaskFilter,
    today: Date,
    sort: Sort,
    after: Option<&CursorPos>,
    limit: u32,
) -> (String, Vec<SqlValue>) {
    let mut w = Where::default();
    if !f.include_archived.unwrap_or(false) {
        w.clause("t.archived_at IS NULL", []);
    }
    if let Some(p) = &f.project {
        w.clause("p.key = ?", [text(p)]);
    }
    let statuses: Vec<SqlValue> = match &f.status {
        Some(s) if !s.is_empty() => s.iter().map(|s| text(s.as_str())).collect(),
        _ => DEFAULT_STATUSES.iter().map(|s| text(s)).collect(),
    };
    let marks = vec!["?"; statuses.len()].join(", ");
    w.clause(&format!("t.status IN ({marks})"), statuses);
    if let Some(p) = f.priority_max {
        w.clause("t.priority <= ?", [SqlValue::Integer(i64::from(p))]);
    }
    for label in f.labels.iter().flatten() {
        w.clause(
            "EXISTS (SELECT 1 FROM task_labels tl JOIN labels l ON l.id = tl.label_id
               WHERE tl.task_id = t.id AND l.name = ?)",
            [text(label)],
        );
    }
    match &f.parent {
        Some(Some(k)) => w.clause(
            "t.parent_id = (SELECT id FROM task_view WHERE key = ?)",
            [text(k)],
        ),
        Some(None) => w.clause("t.parent_id IS NULL", []),
        None => {}
    }
    let bounds = [
        (&f.due_before, "t.due_date < ?"),
        (&f.due_after, "t.due_date > ?"),
        (&f.start_before, "t.start_date < ?"),
        (&f.start_after, "t.start_date > ?"),
    ];
    for (value, sql) in bounds {
        if let Some(d) = value {
            w.clause(sql, [text(d)]);
        }
    }
    let overdue =
        "(t.due_date IS NOT NULL AND t.due_date < ? AND t.status NOT IN ('done','cancelled'))";
    match f.overdue {
        Some(true) => w.clause(overdue, [text(&today.to_string())]),
        Some(false) => w.clause(&format!("NOT {overdue}"), [text(&today.to_string())]),
        None => {}
    }
    let ready = format!("(t.status = 'todo' AND t.archived_at IS NULL AND NOT {UNSATISFIED_DEPS})");
    match f.ready {
        Some(true) => w.clause(&ready, []),
        Some(false) => w.clause(&format!("NOT {ready}"), []),
        None => {}
    }
    match f.blocked_by_deps {
        Some(true) => w.clause(UNSATISFIED_DEPS, []),
        Some(false) => w.clause(&format!("NOT {UNSATISFIED_DEPS}"), []),
        None => {}
    }
    let linked =
        "EXISTS (SELECT 1 FROM links lk WHERE lk.task_id = t.id AND lk.dismissed_at IS NULL)";
    match f.has_github_link {
        Some(true) => w.clause(linked, []),
        Some(false) => w.clause(&format!("NOT {linked}"), []),
        None => {}
    }
    if let Some(q) = &f.text {
        w.clause(
            "(t.id IN (SELECT rowid FROM tasks_fts WHERE tasks_fts MATCH ?)
              OR t.id IN (SELECT c.task_id FROM comments c
                          JOIN comments_fts cf ON cf.rowid = c.id WHERE comments_fts MATCH ?))",
            [text(q), text(q)],
        );
    }
    let (expr, asc) = sort_key(sort);
    if let Some(c) = after {
        let cmp = if asc { ">" } else { "<" };
        w.clause(
            &format!("({expr}, t.id) {cmp} (?, ?)"),
            [c.v.clone(), SqlValue::Integer(c.id)],
        );
    }
    let dir = if asc { "ASC" } else { "DESC" };
    let sql = format!(
        "{} WHERE {} ORDER BY {expr} {dir}, t.id {dir} LIMIT ?",
        tasks::SELECT,
        w.sql.join(" AND ")
    );
    let mut params = w.params;
    params.push(SqlValue::Integer(i64::from(limit)));
    (sql, params)
}

#[derive(Default)]
struct Where {
    sql: Vec<String>,
    params: Vec<SqlValue>,
}

impl Where {
    fn clause(&mut self, sql: &str, params: impl IntoIterator<Item = SqlValue>) {
        self.sql.push(sql.to_string());
        self.params.extend(params);
    }
}

fn text(s: &str) -> SqlValue {
    SqlValue::Text(s.to_string())
}

pub(crate) fn query(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<Vec<TaskRow>, Error> {
    let mut st = conn.prepare(sql)?;
    let rows = st.query_map(params_from_iter(params.iter()), tasks::row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn saved_filter_query(
    conn: &Connection,
    user_id: i64,
    name: &str,
) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT query FROM saved_filters WHERE user_id = ?1 AND name = ?2",
            rusqlite::params![user_id, name],
            |r| r.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_has_no_user_text() {
        let evil = "x'); DROP TABLE tasks;--";
        let f = TaskFilter {
            labels: Some(vec![evil.into()]),
            project: Some(evil.into()),
            text: Some(evil.into()),
            ..TaskFilter::default()
        };
        let today: Date = "2026-12-07".parse().unwrap();
        let (sql, params) = compile(&f, today, Sort::Priority, None, 10);
        assert!(!sql.contains("DROP"), "{sql}");
        assert!(params.contains(&SqlValue::Text(evil.into())));
    }
}
