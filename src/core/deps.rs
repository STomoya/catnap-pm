use std::collections::HashSet;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::Error;
use crate::core::graph::Graph;
use crate::core::store;
use crate::core::tasks::{find_task, vanished};
use crate::core::types::{Status, TaskKey};

const MAX_LAG_DAYS: i64 = 3650;

/// How a dependent's dates relate to its predecessor's (spec 5.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepType {
    #[default]
    FinishToStart,
    StartToStart,
    FinishToFinish,
    StartToFinish,
}

impl DepType {
    pub fn as_str(self) -> &'static str {
        match self {
            DepType::FinishToStart => "finish_to_start",
            DepType::StartToStart => "start_to_start",
            DepType::FinishToFinish => "finish_to_finish",
            DepType::StartToFinish => "start_to_finish",
        }
    }

    pub fn parse(s: &str) -> Result<DepType, Error> {
        match s {
            "finish_to_start" => Ok(DepType::FinishToStart),
            "start_to_start" => Ok(DepType::StartToStart),
            "finish_to_finish" => Ok(DepType::FinishToFinish),
            "start_to_finish" => Ok(DepType::StartToFinish),
            _ => Err(Error::Internal(format!("unknown dependency type {s:?}"))),
        }
    }
}

/// One requested edge: the task depends on `task`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepSpec {
    pub task: TaskKey,
    pub dep_type: DepType,
    pub lag_days: i64,
}

/// Input-only checks: lag range, duplicates, and a key in both the add and remove lists.
pub(crate) fn validate_specs(add: &[DepSpec], remove: &[TaskKey]) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for s in add {
        if !(-MAX_LAG_DAYS..=MAX_LAG_DAYS).contains(&s.lag_days) {
            return Err(Error::Validation(format!(
                "lag_days must be between -{MAX_LAG_DAYS} and {MAX_LAG_DAYS}"
            )));
        }
        if !seen.insert(s.task.to_string()) {
            return Err(Error::Validation(format!(
                "{} is listed twice in the dependencies",
                s.task
            )));
        }
    }
    if let Some(k) = remove.iter().find(|k| seen.contains(&k.to_string())) {
        return Err(Error::Validation(format!(
            "{k} is in both depends_on_add and depends_on_remove"
        )));
    }
    Ok(())
}

/// The other end of an edge, as `get_task` shows it.
#[derive(Debug, Clone, Serialize)]
pub struct DepLink {
    pub task: String,
    pub title: String,
    pub status: Status,
    #[serde(rename = "type")]
    pub dep_type: DepType,
    pub lag_days: i64,
}

/// A task's edges in both directions.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Dependencies {
    pub depends_on: Vec<DepLink>,
    pub dependents: Vec<DepLink>,
}

pub(crate) fn dependencies(conn: &Connection, task_id: i64) -> Result<Dependencies, Error> {
    let (preds, succs) = store::deps::links(conn, task_id)?;
    let convert = |rows: Vec<store::deps::LinkRow>| -> Result<Vec<DepLink>, Error> {
        rows.into_iter()
            .map(|r| {
                Ok(DepLink {
                    task: r.key,
                    title: r.title,
                    status: Status::parse(&r.status)?,
                    dep_type: DepType::parse(&r.dep_type)?,
                    lag_days: r.lag_days,
                })
            })
            .collect()
    };
    Ok(Dependencies {
        depends_on: convert(preds)?,
        dependents: convert(succs)?,
    })
}

fn entry(task: &str, dep_type: &str, lag_days: i64) -> Value {
    json!({ "task": task, "type": dep_type, "lag_days": lag_days })
}

/// Removes, then adds, edges of task `id`; returns the diff's added and removed entries.
/// `parent_id` is the task's parent after this write, which may not be stored yet.
pub(crate) fn apply(
    conn: &Connection,
    key: &TaskKey,
    id: i64,
    parent_id: Option<i64>,
    add: &[DepSpec],
    remove: &[TaskKey],
) -> Result<(Vec<Value>, Vec<Value>), Error> {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    for k in remove {
        let pred = find_task(conn, k)?;
        if let Some((t, lag)) = store::deps::get(conn, id, pred.id)? {
            store::deps::delete(conn, id, pred.id)?;
            removed.push(entry(&pred.key, &t, lag));
        }
    }
    if add.is_empty() {
        return Ok((added, removed));
    }
    let family = family(conn, id, parent_id)?;
    let mut graph = Graph::from_edges(&store::deps::all_edges(conn)?);
    for s in add {
        let pred = find_task(conn, &s.task)?;
        if pred.archived_at.is_some() {
            return Err(Error::Validation(format!(
                "{} is archived; unarchive it before depending on it",
                pred.key
            )));
        }
        if family.contains(&pred.id) {
            return Err(Error::Validation(format!(
                "{key} and {} are parent and subtask; they cannot depend on each other",
                pred.key
            )));
        }
        if let Some(path) = graph.cycle_if_added(id, pred.id) {
            return Err(cycle_error(conn, &path));
        }
        let (t, lag) = (s.dep_type.as_str(), s.lag_days);
        match store::deps::get(conn, id, pred.id)? {
            Some((old_t, old_lag)) if old_t == t && old_lag == lag => continue,
            Some((old_t, old_lag)) => removed.push(entry(&pred.key, &old_t, old_lag)),
            None => graph.add(id, pred.id),
        }
        store::deps::upsert(conn, id, pred.id, t, lag)?;
        added.push(entry(&pred.key, t, lag));
    }
    Ok((added, removed))
}

/// Ancestors (under `parent_id`) and descendants of `id`; a task may not depend on any of them.
fn family(conn: &Connection, id: i64, parent_id: Option<i64>) -> Result<HashSet<i64>, Error> {
    let mut ids: HashSet<i64> = store::tasks::descendant_ids(conn, id)?
        .into_iter()
        .collect();
    ids.extend(ancestors(conn, parent_id)?);
    Ok(ids)
}

/// `parent_id` and every task above it.
fn ancestors(conn: &Connection, parent_id: Option<i64>) -> Result<Vec<i64>, Error> {
    let mut out = Vec::new();
    let mut next = parent_id;
    while let Some(pid) = next {
        if out.contains(&pid) {
            break;
        }
        out.push(pid);
        next = store::tasks::get_by_id(conn, pid)?
            .ok_or_else(|| vanished(pid))?
            .parent_id;
    }
    Ok(out)
}

/// Rejects a parent change that would put a task and one it depends on (or a dependent) in one line of descent.
pub(crate) fn check_reparent(
    conn: &Connection,
    key: &TaskKey,
    id: i64,
    new_parent: i64,
) -> Result<(), Error> {
    let mut subtree = store::tasks::descendant_ids(conn, id)?;
    subtree.push(id);
    let above = ancestors(conn, Some(new_parent))?;
    let Some((task, dep)) = store::deps::edge_between(conn, &subtree, &above)? else {
        return Ok(());
    };
    let key_of = |i: i64| -> Result<String, Error> {
        Ok(store::tasks::get_by_id(conn, i)?
            .ok_or_else(|| vanished(i))?
            .key)
    };
    Err(Error::Validation(format!(
        "cannot move {key} there: {} depends on {}, and a parent and its subtask cannot depend on each other; remove the dependency first",
        key_of(task)?,
        key_of(dep)?
    )))
}

fn cycle_error(conn: &Connection, path: &[i64]) -> Error {
    let keys: Result<Vec<String>, Error> = path
        .iter()
        .map(|&i| {
            store::tasks::get_by_id(conn, i)?
                .map(|r| r.key)
                .ok_or_else(|| vanished(i))
        })
        .collect();
    match keys {
        Ok(keys) => Error::Cycle(format!(
            "adding this dependency would create a cycle: {} (A -> B means A depends on B)",
            keys.join(" -> ")
        )),
        Err(e) => e,
    }
}
