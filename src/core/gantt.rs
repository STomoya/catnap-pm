use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use rusqlite::Connection;
use serde::Serialize;

use crate::core::schedule::{Violation, project_violations};
use crate::core::store::tasks::TaskRow;
use crate::core::store::{self, Store};
use crate::core::types::{ProjectKey, Status, parse_date};
use crate::core::{Ctx, Error, calendar};

/// What the Gantt view draws for one project.
#[derive(Debug, Clone, Serialize)]
pub struct Gantt {
    pub today: Date,
    pub timezone: String,
    pub tasks: Vec<GanttTask>,
    /// Visible tasks left out because they have no dates.
    pub undated: usize,
    pub violations: Vec<Violation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GanttTask {
    pub key: String,
    pub title: String,
    pub status: Status,
    pub revision: i64,
    /// A task with one date draws as a one-day bar on it.
    pub start: Date,
    pub end: Date,
    pub has_start: bool,
    pub has_due: bool,
    pub baseline_start: Option<Date>,
    pub baseline_end: Option<Date>,
    pub progress: u8,
    /// Predecessors that are also on the chart.
    pub dependencies: Vec<String>,
    /// The task is the dependent side of a date-rule violation.
    pub violated: bool,
}

/// Bars, arrows, baselines and violations for a project's dated, non-archived, non-backlog, non-cancelled tasks.
pub async fn gantt(store: &Store, ctx: &Ctx, project: &ProjectKey) -> Result<Gantt, Error> {
    let user_id = ctx.user_id;
    let project = project.clone();
    store.read(move |c| build(c, user_id, &project)).await
}

fn build(c: &Connection, user_id: i64, project: &ProjectKey) -> Result<Gantt, Error> {
    let tz = store::auth::user_timezone(c, user_id)?;
    let (today, timezone) = calendar::today_and_zone(&tz)?;
    let p = store::projects::get_by_key(c, project.as_str())?
        .ok_or_else(|| Error::NotFound(format!("project {project} not found")))?;
    let violations = project_violations(c, p.id)?;
    let violated: HashSet<&str> = violations.iter().map(|v| v.task.as_str()).collect();
    let mut undated = 0;
    let mut shown: Vec<TaskRow> = Vec::new();
    for row in store::tasks::project_rows(c, p.id)? {
        let status = Status::parse(&row.status)?;
        if matches!(status, Status::Backlog | Status::Cancelled) {
            continue;
        }
        if row.start_date.is_none() && row.due_date.is_none() {
            undated += 1;
            continue;
        }
        shown.push(row);
    }
    let ids: HashMap<i64, &str> = shown.iter().map(|r| (r.id, r.key.as_str())).collect();
    let mut deps: HashMap<i64, Vec<String>> = HashMap::new();
    for e in store::schedule::edges(c)? {
        if ids.contains_key(&e.task_id) && ids.contains_key(&e.dep_id) {
            deps.entry(e.task_id).or_default().push(e.dep_key);
        }
    }
    let mut tasks = shown
        .iter()
        .map(|r| bar(r, deps.remove(&r.id).unwrap_or_default(), &violated))
        .collect::<Result<Vec<_>, _>>()?;
    tasks.sort_by_key(|t| t.start);
    Ok(Gantt {
        today,
        timezone,
        tasks,
        undated,
        violations,
    })
}

fn bar(
    r: &TaskRow,
    dependencies: Vec<String>,
    violated: &HashSet<&str>,
) -> Result<GanttTask, Error> {
    let start = date("start_date", &r.start_date)?;
    let due = date("due_date", &r.due_date)?;
    let (Some(s), Some(e)) = (start.or(due), due.or(start)) else {
        return Err(Error::Internal(format!("task {} has no dates", r.key)));
    };
    let status = Status::parse(&r.status)?;
    Ok(GanttTask {
        key: r.key.clone(),
        title: r.title.clone(),
        status,
        revision: r.revision,
        start: s,
        end: e,
        has_start: start.is_some(),
        has_due: due.is_some(),
        baseline_start: date("baseline_start", &r.baseline_start)?,
        baseline_end: date("baseline_end", &r.baseline_end)?,
        progress: if status == Status::Done { 100 } else { 0 },
        dependencies,
        violated: violated.contains(r.key.as_str()),
    })
}

fn date(field: &str, v: &Option<String>) -> Result<Option<Date>, Error> {
    v.as_deref().map(|s| parse_date(field, s)).transpose()
}
