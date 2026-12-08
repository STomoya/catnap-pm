use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use serde::Serialize;

use crate::core::Error;
use crate::core::calendar::{add_days, days_between};
use crate::core::deps::DepType;
use crate::core::graph::Graph;
use crate::core::store;
use crate::core::types::{Status, parse_date};
use rusqlite::Connection;

/// A task's dates as shifting sees them. Done, cancelled and archived tasks are not `movable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DatedTask {
    pub start: Option<Date>,
    pub due: Option<Date>,
    pub movable: bool,
}

/// `task` depends on `depends_on`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edge {
    pub task: i64,
    pub depends_on: i64,
    pub dep_type: DepType,
    pub lag_days: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum DateField {
    #[serde(rename = "start_date")]
    Start,
    #[serde(rename = "due_date")]
    Due,
}

/// The dependent's date the edge constrains and its earliest allowed value; `None` when a date is missing.
pub(crate) fn earliest(
    edge: &Edge,
    pred: &DatedTask,
    dep: &DatedTask,
) -> Result<Option<(DateField, Date)>, Error> {
    // Dates are inclusive, so finish_to_start starts the day after and start_to_finish ends the day before.
    let (base, offset, field) = match edge.dep_type {
        DepType::FinishToStart => (pred.due, 1, DateField::Start),
        DepType::StartToStart => (pred.start, 0, DateField::Start),
        DepType::FinishToFinish => (pred.due, 0, DateField::Due),
        DepType::StartToFinish => (pred.start, -1, DateField::Due),
    };
    let target = match field {
        DateField::Start => dep.start,
        DateField::Due => dep.due,
    };
    let (Some(base), Some(_)) = (base, target) else {
        return Ok(None);
    };
    Ok(Some((field, add_days(base, offset + edge.lag_days)?)))
}

/// New dates for one task moved by a shift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shift {
    pub id: i64,
    pub start: Option<Date>,
    pub due: Option<Date>,
}

/// Dependents of `root` pushed later just enough to satisfy edges from tasks moved in this shift (spec 5.3).
/// `tasks[root]` already holds the root's new dates.
pub(crate) fn plan_shift(
    tasks: &HashMap<i64, DatedTask>,
    edges: &[Edge],
    root: i64,
) -> Result<Vec<Shift>, Error> {
    let pairs: Vec<(i64, i64)> = edges.iter().map(|e| (e.task, e.depends_on)).collect();
    let mut incoming: HashMap<i64, Vec<&Edge>> = HashMap::new();
    for e in edges {
        incoming.entry(e.task).or_default().push(e);
    }
    let mut current = tasks.clone();
    let mut moved = HashSet::from([root]);
    let mut plan = Vec::new();
    for id in Graph::from_edges(&pairs).dependents_in_order(root) {
        let Some(dep) = current.get(&id).filter(|t| t.movable) else {
            continue;
        };
        let mut delta = 0;
        for e in incoming.get(&id).into_iter().flatten() {
            let Some(pred) = current
                .get(&e.depends_on)
                .filter(|_| moved.contains(&e.depends_on))
            else {
                continue;
            };
            if let Some((field, min)) = earliest(e, pred, dep)? {
                let actual = match field {
                    DateField::Start => dep.start,
                    DateField::Due => dep.due,
                };
                if let Some(actual) = actual {
                    delta = delta.max(days_between(actual, min));
                }
            }
        }
        if delta == 0 {
            continue;
        }
        let shifted = DatedTask {
            start: dep.start.map(|d| add_days(d, delta)).transpose()?,
            due: dep.due.map(|d| add_days(d, delta)).transpose()?,
            movable: true,
        };
        plan.push(Shift {
            id,
            start: shifted.start,
            due: shifted.due,
        });
        current.insert(id, shifted);
        moved.insert(id);
    }
    Ok(plan)
}

/// Loads the shifting inputs; `root` gets the dates it has after this update.
pub(crate) fn load(
    conn: &Connection,
    root: i64,
    root_dates: (Option<Date>, Option<Date>),
) -> Result<(HashMap<i64, DatedTask>, Vec<Edge>), Error> {
    let (rows, raw_edges) = store::deps::shift_inputs(conn)?;
    let date = |s: Option<String>| s.map(|s| parse_date("date", &s)).transpose();
    let mut tasks = HashMap::new();
    for r in rows {
        let movable = !r.archived && !Status::parse(&r.status)?.is_finished();
        let t = DatedTask {
            start: date(r.start_date)?,
            due: date(r.due_date)?,
            movable,
        };
        tasks.insert(r.id, t);
    }
    if let Some(t) = tasks.get_mut(&root) {
        (t.start, t.due) = root_dates;
    }
    let edges = raw_edges
        .into_iter()
        .map(|(task, depends_on, t, lag_days)| {
            Ok(Edge {
                task,
                depends_on,
                dep_type: DepType::parse(&t)?,
                lag_days,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok((tasks, edges))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn task(start: &str, due: &str) -> DatedTask {
        DatedTask {
            start: Some(d(start)),
            due: Some(d(due)),
            movable: true,
        }
    }

    fn edge(task: i64, depends_on: i64, dep_type: DepType, lag_days: i64) -> Edge {
        Edge {
            task,
            depends_on,
            dep_type,
            lag_days,
        }
    }

    #[test]
    fn earliest_each_type() {
        let pred = task("2026-12-01", "2026-12-05");
        let dep = task("2026-12-01", "2026-12-01");
        let cases = [
            (DepType::FinishToStart, 2, DateField::Start, "2026-12-08"),
            (DepType::StartToStart, 2, DateField::Start, "2026-12-03"),
            (DepType::FinishToFinish, 2, DateField::Due, "2026-12-07"),
            (DepType::StartToFinish, 2, DateField::Due, "2026-12-02"),
            (DepType::FinishToStart, -3, DateField::Start, "2026-12-03"),
        ];
        for (t, lag, field, want) in cases {
            let got = earliest(&edge(2, 1, t, lag), &pred, &dep).unwrap();
            assert_eq!(got, Some((field, d(want))), "{t:?} lag {lag}");
        }
        let dateless = DatedTask {
            start: None,
            due: None,
            movable: true,
        };
        let fs = edge(2, 1, DepType::FinishToStart, 0);
        assert_eq!(earliest(&fs, &pred, &dateless).unwrap(), None);
        assert_eq!(earliest(&fs, &dateless, &dep).unwrap(), None);
    }

    fn fs(task: i64, depends_on: i64) -> Edge {
        edge(task, depends_on, DepType::FinishToStart, 0)
    }

    #[test]
    fn chain_shift_keeps_duration() {
        let tasks = HashMap::from([
            (1, task("2026-12-01", "2026-12-10")),
            (2, task("2026-12-08", "2026-12-09")),
            (3, task("2026-12-10", "2026-12-10")),
        ]);
        let plan = plan_shift(&tasks, &[fs(2, 1), fs(3, 2)], 1).unwrap();
        assert_eq!(
            plan,
            vec![
                Shift {
                    id: 2,
                    start: Some(d("2026-12-11")),
                    due: Some(d("2026-12-12")),
                },
                Shift {
                    id: 3,
                    start: Some(d("2026-12-13")),
                    due: Some(d("2026-12-13")),
                },
            ]
        );
    }

    #[test]
    fn never_moves_earlier() {
        let tasks = HashMap::from([
            (1, task("2026-12-01", "2026-12-02")),
            (2, task("2026-12-20", "2026-12-21")),
        ]);
        assert!(plan_shift(&tasks, &[fs(2, 1)], 1).unwrap().is_empty());
    }

    #[test]
    fn dateless_dependent_untouched() {
        let tasks = HashMap::from([
            (1, task("2026-12-01", "2026-12-10")),
            (
                2,
                DatedTask {
                    start: None,
                    due: None,
                    movable: true,
                },
            ),
            (3, task("2026-12-01", "2026-12-01")),
        ]);
        assert!(
            plan_shift(&tasks, &[fs(2, 1), fs(3, 2)], 1)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn done_task_blocks_propagation() {
        let mut done = task("2026-12-01", "2026-12-01");
        done.movable = false;
        let tasks = HashMap::from([
            (1, task("2026-12-01", "2026-12-10")),
            (2, done),
            (3, task("2026-12-02", "2026-12-02")),
        ]);
        assert!(
            plan_shift(&tasks, &[fs(2, 1), fs(3, 2)], 1)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn old_violation_from_unmoved_pred_ignored() {
        let tasks = HashMap::from([
            (1, task("2026-12-01", "2026-12-10")),
            (9, task("2026-12-01", "2026-12-30")),
            (4, task("2026-12-05", "2026-12-06")),
        ]);
        let plan = plan_shift(&tasks, &[fs(4, 1), fs(4, 9)], 1).unwrap();
        assert_eq!(plan[0].start, Some(d("2026-12-11")));
    }

    #[test]
    fn shift_out_of_range_is_validation() {
        let tasks = HashMap::from([
            (1, task("9999-12-01", "9999-12-01")),
            (2, task("9999-12-01", "9999-12-01")),
        ]);
        let e = edge(2, 1, DepType::FinishToStart, 3650);
        assert_eq!(
            plan_shift(&tasks, &[e], 1).unwrap_err().code(),
            "validation"
        );
    }

    fn field(t: &DatedTask, f: DateField) -> Option<Date> {
        match f {
            DateField::Start => t.start,
            DateField::Due => t.due,
        }
    }

    type Spec = (i64, i64, bool, bool);

    fn arb_tasks() -> impl Strategy<Value = Vec<Spec>> {
        prop::collection::vec(
            (
                0i64..30,
                0i64..5,
                prop::bool::weighted(0.9),
                prop::bool::weighted(0.8),
            ),
            12,
        )
    }

    fn arb_edges() -> impl Strategy<Value = Vec<(i64, i64, u8, i64)>> {
        prop::collection::vec((1i64..12, 0i64..12, 0u8..4, -5i64..5), 0..30)
    }

    proptest! {
        #[test]
        fn shift_satisfies_and_never_earlier(specs in arb_tasks(), raw in arb_edges(), root in 0i64..12, delta in 1i64..20) {
            let base = d("2026-12-01");
            let mut tasks: HashMap<i64, DatedTask> = HashMap::new();
            for (i, (off, dur, dated, movable)) in specs.iter().enumerate() {
                let start = add_days(base, *off).unwrap();
                tasks.insert(i as i64, DatedTask {
                    start: dated.then_some(start),
                    due: dated.then(|| add_days(start, *dur).unwrap()),
                    movable: *movable,
                });
            }
            let types = [DepType::FinishToStart, DepType::StartToStart, DepType::FinishToFinish, DepType::StartToFinish];
            let mut seen = HashSet::new();
            let edges: Vec<Edge> = raw.iter()
                .filter(|(a, b, _, _)| b < a && seen.insert((*a, *b)))
                .map(|(a, b, t, lag)| edge(*a, *b, types[*t as usize], *lag))
                .collect();
            let before = tasks.clone();
            if let Some(r) = tasks.get_mut(&root) {
                r.start = r.start.map(|s| add_days(s, delta).unwrap());
                r.due = r.due.map(|s| add_days(s, delta).unwrap());
            }
            let plan = plan_shift(&tasks, &edges, root).unwrap();
            let mut moved: HashSet<i64> = HashSet::from([root]);
            for s in &plan {
                let t = tasks.get_mut(&s.id).unwrap();
                let old = &before[&s.id];
                prop_assert!(t.movable);
                prop_assert!(s.start >= old.start && s.due >= old.due);
                if let (Some(a), Some(b), Some(c), Some(e)) = (s.start, s.due, old.start, old.due) {
                    prop_assert_eq!(days_between(a, b), days_between(c, e));
                }
                t.start = s.start;
                t.due = s.due;
                moved.insert(s.id);
            }
            for e in &edges {
                let (pred, dep) = (&tasks[&e.depends_on], &tasks[&e.task]);
                if !moved.contains(&e.depends_on) || !dep.movable {
                    continue;
                }
                if let Some((f, min)) = earliest(e, pred, dep).unwrap() {
                    prop_assert!(field(dep, f).unwrap() >= min, "edge {:?}", e);
                }
            }
        }
    }
}
