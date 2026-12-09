use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use rusqlite::Connection;
use serde::Serialize;

use crate::core::calendar::{self, add_days};
use crate::core::critical_path::{CpNode, critical_path, duration_days};
use crate::core::deps::DepType;
use crate::core::shift::{DateField, DatedTask, Edge, earliest};
use crate::core::store::schedule::EdgeDetail;
use crate::core::store::tasks::TaskRow;
use crate::core::store::{self, Store};
use crate::core::task_list::{TaskListItem, list_item};
use crate::core::types::{ProjectKey, Status, TaskKey, parse_date};
use crate::core::{Ctx, Error};

const MAX_HORIZON_DAYS: u32 = 90;
/// Caps each bucket so a large project cannot flood an agent's context; `counts` has the totals.
const BUCKET_CAP: usize = 50;

#[derive(Debug, Clone)]
pub struct ScheduleQuery {
    pub project: Option<ProjectKey>,
    pub horizon_days: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Schedule {
    pub today: Date,
    pub timezone: String,
    pub horizon_days: u32,
    pub overdue: Vec<TaskListItem>,
    pub due_soon: Vec<TaskListItem>,
    pub blocked: Vec<TaskListItem>,
    pub ready: Vec<TaskListItem>,
    pub constraint_violations: Vec<Violation>,
    pub critical_path: Vec<CpStep>,
    pub counts: Counts,
}

/// A dependency whose date rule (spec 5.3) does not hold.
#[derive(Debug, Clone, Serialize)]
pub struct Violation {
    pub task: String,
    pub depends_on: String,
    #[serde(rename = "type")]
    pub dep_type: DepType,
    pub lag_days: i64,
    /// `start_date` or `due_date` of `task`.
    pub field: String,
    pub required: Date,
    pub actual: Date,
}

#[derive(Debug, Clone, Serialize)]
pub struct CpStep {
    pub task: String,
    pub title: String,
    pub duration_days: i64,
}

/// Full bucket sizes before the cap.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Counts {
    pub overdue: usize,
    pub due_soon: usize,
    pub blocked: usize,
    pub ready: usize,
    pub constraint_violations: usize,
}

struct Item {
    row: TaskRow,
    status: Status,
    priority: i64,
    start: Option<Date>,
    due: Option<Date>,
    project: String,
    seq: i64,
    blocked_by_deps: bool,
}

impl Item {
    fn open(&self) -> bool {
        !self.status.is_finished()
    }

    fn key_order(&self, other: &Item) -> Ordering {
        (&self.project, self.seq).cmp(&(&other.project, other.seq))
    }
}

/// What to work on next (spec 5.5): overdue, due soon, blocked, ready, date violations and the critical path.
/// Today's date in the user's time zone (spec 5.1a), for "overdue" and "due soon" displays.
pub async fn user_today(store: &Store, user_id: i64) -> Result<jiff::civil::Date, Error> {
    store
        .read(move |c| calendar::today(&store::auth::user_timezone(c, user_id)?))
        .await
}

pub async fn get_schedule(store: &Store, ctx: &Ctx, q: ScheduleQuery) -> Result<Schedule, Error> {
    if !(1..=MAX_HORIZON_DAYS).contains(&q.horizon_days) {
        return Err(Error::Validation(format!(
            "horizon_days must be 1 to {MAX_HORIZON_DAYS}"
        )));
    }
    let user_id = ctx.user_id;
    store.read(move |c| build(c, user_id, &q)).await
}

fn build(c: &Connection, user_id: i64, q: &ScheduleQuery) -> Result<Schedule, Error> {
    let tz = store::auth::user_timezone(c, user_id)?;
    let (today, timezone) = calendar::today_and_zone(&tz)?;
    let project_id = match &q.project {
        Some(k) => Some(
            store::projects::get_by_key(c, k.as_str())?
                .ok_or_else(|| {
                    Error::NotFound(format!(
                        "project {k} not found; call list_projects to find keys"
                    ))
                })?
                .id,
        ),
        None => None,
    };
    let items = load_items(c, project_id)?;
    let horizon_end = add_days(today, i64::from(q.horizon_days))?;
    let by_due = |a: &&Item, b: &&Item| {
        a.due
            .cmp(&b.due)
            .then(a.priority.cmp(&b.priority))
            .then_with(|| a.key_order(b))
    };
    let by_priority = |a: &&Item, b: &&Item| {
        a.priority
            .cmp(&b.priority)
            .then(none_last(a.due, b.due))
            .then_with(|| a.key_order(b))
    };
    let pick = |keep: &dyn Fn(&Item) -> bool, order: &dyn Fn(&&Item, &&Item) -> Ordering| {
        let mut v: Vec<&Item> = items.iter().filter(|i| keep(i)).collect();
        v.sort_by(order);
        v
    };
    let overdue = pick(&|i| i.open() && i.due.is_some_and(|d| d < today), &by_due);
    let due_soon = pick(
        &|i| i.open() && i.due.is_some_and(|d| d >= today && d <= horizon_end),
        &by_due,
    );
    let blocked = pick(
        &|i| {
            i.status == Status::Blocked
                || (matches!(i.status, Status::Todo | Status::Doing) && i.blocked_by_deps)
        },
        &by_priority,
    );
    let ready = pick(
        &|i| i.status == Status::Todo && !i.blocked_by_deps,
        &by_priority,
    );
    let edges = store::schedule::edges(c)?;
    let violations = violations(&items, &edges)?;
    let counts = Counts {
        overdue: overdue.len(),
        due_soon: due_soon.len(),
        blocked: blocked.len(),
        ready: ready.len(),
        constraint_violations: violations.len(),
    };
    Ok(Schedule {
        today,
        timezone,
        horizon_days: q.horizon_days,
        overdue: listed(c, &overdue)?,
        due_soon: listed(c, &due_soon)?,
        blocked: listed(c, &blocked)?,
        ready: listed(c, &ready)?,
        constraint_violations: violations.into_iter().take(BUCKET_CAP).collect(),
        critical_path: path(&items, &edges),
        counts,
    })
}

/// Every date-rule violation among one project's open tasks, uncapped.
pub(crate) fn project_violations(c: &Connection, project_id: i64) -> Result<Vec<Violation>, Error> {
    violations(
        &load_items(c, Some(project_id))?,
        &store::schedule::edges(c)?,
    )
}

fn none_last(a: Option<Date>, b: Option<Date>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn date(s: &Option<String>) -> Result<Option<Date>, Error> {
    s.as_deref().map(|s| parse_date("date", s)).transpose()
}

fn load_items(c: &Connection, project_id: Option<i64>) -> Result<Vec<Item>, Error> {
    let blocked: HashSet<i64> = store::schedule::blocked_by_deps(c)?;
    store::schedule::scope(c, project_id)?
        .into_iter()
        .map(|row| {
            let key = TaskKey::parse(&row.key)?;
            Ok(Item {
                status: Status::parse(&row.status)?,
                priority: row.priority,
                start: date(&row.start_date)?,
                due: date(&row.due_date)?,
                project: key.project.as_str().to_string(),
                seq: key.seq,
                blocked_by_deps: blocked.contains(&row.id),
                row,
            })
        })
        .collect()
}

fn listed(c: &Connection, items: &[&Item]) -> Result<Vec<TaskListItem>, Error> {
    items
        .iter()
        .take(BUCKET_CAP)
        .map(|i| list_item(c, i.row.clone()))
        .collect()
}

fn violations(items: &[Item], edges: &[EdgeDetail]) -> Result<Vec<Violation>, Error> {
    let by_id: HashMap<i64, &Item> = items.iter().map(|i| (i.row.id, i)).collect();
    let mut out: Vec<(&Item, Violation)> = Vec::new();
    for e in edges {
        let Some(dep) = by_id.get(&e.task_id).filter(|i| i.open()) else {
            continue;
        };
        if e.pred_archived {
            continue;
        }
        let edge = Edge {
            task: e.task_id,
            depends_on: e.dep_id,
            dep_type: DepType::parse(&e.dep_type)?,
            lag_days: e.lag_days,
        };
        let pred = DatedTask {
            start: date(&e.pred_start)?,
            due: date(&e.pred_due)?,
            movable: false,
        };
        let dep_dates = DatedTask {
            start: dep.start,
            due: dep.due,
            movable: false,
        };
        // A requirement past the last supported date can never be met by a stored date, so it is no violation to report.
        let Some((field, required)) = earliest(&edge, &pred, &dep_dates).ok().flatten() else {
            continue;
        };
        let (name, actual) = match field {
            DateField::Start => ("start_date", dep.start),
            DateField::Due => ("due_date", dep.due),
        };
        if let Some(actual) = actual.filter(|a| *a < required) {
            out.push((
                dep,
                Violation {
                    task: dep.row.key.clone(),
                    depends_on: e.dep_key.clone(),
                    dep_type: edge.dep_type,
                    lag_days: e.lag_days,
                    field: name.to_string(),
                    required,
                    actual,
                },
            ));
        }
    }
    out.sort_by(|a, b| {
        a.0.key_order(b.0)
            .then_with(|| a.1.depends_on.cmp(&b.1.depends_on))
    });
    Ok(out.into_iter().map(|(_, v)| v).collect())
}

fn path(items: &[Item], edges: &[EdgeDetail]) -> Vec<CpStep> {
    let open: Vec<&Item> = items.iter().filter(|i| i.open()).collect();
    let nodes: Vec<CpNode> = open
        .iter()
        .map(|i| CpNode {
            id: i.row.id,
            project: i.project.clone(),
            seq: i.seq,
            start: i.start,
            duration: duration_days(i.start, i.due, i.row.estimate_minutes),
        })
        .collect();
    let pairs: Vec<(i64, i64)> = edges.iter().map(|e| (e.task_id, e.dep_id)).collect();
    let by_id: HashMap<i64, (&Item, i64)> = open
        .iter()
        .zip(&nodes)
        .map(|(i, n)| (i.row.id, (*i, n.duration)))
        .collect();
    critical_path(&nodes, &pairs)
        .into_iter()
        .filter_map(|id| by_id.get(&id))
        .map(|(i, duration)| CpStep {
            task: i.row.key.clone(),
            title: i.row.title.clone(),
            duration_days: *duration,
        })
        .collect()
}
