//! Undo of one transaction's task changes (spec 5.9, plan decision 7).

use std::collections::HashSet;

use serde_json::Value;

use crate::core::deps::{DepSpec, DepType};
use crate::core::store::{self, Store, Tx};
use crate::core::tasks::{TaskBrief, TaskPatch, ValidPatch, apply_update};
use crate::core::types::{Status, TaskKey};
use crate::core::{Ctx, Error};

/// Reverts every task event written in the same transaction as `event_id`, all or nothing.
/// Any task changed since then makes it a `Conflict` and nothing is written.
pub async fn undo(store: &Store, ctx: &Ctx, event_id: i64) -> Result<Vec<TaskBrief>, Error> {
    store.write(ctx, move |tx| undo_in_tx(tx, event_id)).await
}

fn undo_in_tx(tx: &mut Tx, event_id: i64) -> Result<Vec<TaskBrief>, Error> {
    let ev = store::events::get(tx.conn(), event_id)?
        .ok_or_else(|| Error::NotFound(format!("event {event_id} not found")))?;
    if ev.entity_type != "task" {
        return Err(Error::Validation("only task changes can be undone".into()));
    }
    let events: Vec<_> = store::events::in_tx(tx.conn(), ev.tx_id.unwrap_or(ev.id))?
        .into_iter()
        .filter(|e| e.entity_type == "task")
        .collect();
    let note = format!("undo of event {event_id}");
    let mut checked = HashSet::new();
    let mut later = Vec::new();
    let mut unarchive = Vec::new();
    // Newest first, so each task's revision is checked against its last event in the transaction.
    for e in events.iter().rev() {
        let key = TaskKey::parse(e.entity_key.as_deref().unwrap_or_default())?;
        let diff: Value = serde_json::from_str(e.diff.as_deref().unwrap_or("{}"))
            .map_err(|err| Error::Internal(format!("event {} diff: {err}", e.id)))?;
        let mut patch = inverse(&e.action, &diff)?;
        if patch.archived == Some(true) {
            refuse_if_live_subtasks(tx, e.entity_id, &key, &events)?;
        }
        if !checked.insert(e.entity_id) {
            patch.expected_revision = None;
        }
        patch.note = Some(note.clone());
        if patch.archived == Some(false) {
            unarchive.push((depth(tx, e.entity_id)?, key, patch));
        } else {
            later.push((key, patch));
        }
    }
    // A subtask can only come back under a live parent, so unarchive top-down.
    unarchive.sort_by_key(|u| u.0);
    let ordered = later
        .into_iter()
        .chain(unarchive.into_iter().map(|(_, k, p)| (k, p)));
    let mut changed: Vec<TaskBrief> = Vec::new();
    for (key, patch) in ordered {
        let w = apply_update(tx, &key, ValidPatch::for_undo(patch)?)?;
        for t in std::iter::once(TaskBrief::from(&w.task)).chain(w.changed) {
            changed.retain(|c| c.key != t.key);
            changed.push(t);
        }
    }
    Ok(changed)
}

/// Undo cascades nothing, and subtasks added later have no inverse here, so re-archiving the parent
/// (undoing its creation or its unarchive) would leave them live under an archived task.
fn refuse_if_live_subtasks(
    tx: &Tx,
    id: i64,
    key: &TaskKey,
    events: &[store::events::Row],
) -> Result<(), Error> {
    let later = store::tasks::children(tx.conn(), id)?
        .into_iter()
        .any(|c| !events.iter().any(|e| e.entity_id == c.id));
    if later {
        return Err(Error::Validation(format!(
            "cannot undo this change to {key}: it would archive a task that has live subtasks; archive them first"
        )));
    }
    Ok(())
}

/// Number of ancestors above task `id`.
fn depth(tx: &Tx, id: i64) -> Result<usize, Error> {
    let mut n = 0;
    let mut cur = store::tasks::get_by_id(tx.conn(), id)?.and_then(|r| r.parent_id);
    while let Some(pid) = cur {
        n += 1;
        cur = store::tasks::get_by_id(tx.conn(), pid)?.and_then(|r| r.parent_id);
    }
    Ok(n)
}

fn old(v: &Value) -> &Value {
    &v["old"]
}

fn text(v: &Value) -> Result<String, Error> {
    v.as_str().map(str::to_owned).ok_or_else(|| bad("text"))
}

fn bad(what: &str) -> Error {
    Error::Internal(format!("event diff has a malformed {what}"))
}

fn revision_new(diff: &Value) -> Option<i64> {
    diff["revision"]["new"].as_i64()
}

/// The patch that puts a task back the way one event found it.
fn inverse(action: &str, diff: &Value) -> Result<TaskPatch, Error> {
    let mut p = TaskPatch {
        expected_revision: revision_new(diff),
        ..TaskPatch::default()
    };
    if action == "create" {
        p.archived = Some(true);
        return Ok(p);
    }
    let Some(fields) = diff.as_object() else {
        return Ok(p);
    };
    for (name, v) in fields {
        match name.as_str() {
            "revision" => {}
            "title" => p.title = Some(text(old(v))?),
            "body" => p.body = Some(text(old(v))?),
            "status" => p.status = Some(Status::parse(&text(old(v))?)?),
            "priority" => {
                p.priority = Some(
                    old(v)
                        .as_u64()
                        .and_then(|n| u8::try_from(n).ok())
                        .ok_or_else(|| bad("priority"))?,
                )
            }
            "parent" => p.parent = Some(old(v).as_str().map(TaskKey::parse).transpose()?),
            "start_date" => p.start_date = Some(old(v).as_str().map(str::to_owned)),
            "due_date" => p.due_date = Some(old(v).as_str().map(str::to_owned)),
            "baseline_start" => p.baseline_start = Some(old(v).as_str().map(str::to_owned)),
            "baseline_end" => p.baseline_end = Some(old(v).as_str().map(str::to_owned)),
            "estimate_minutes" => p.estimate_minutes = Some(old(v).as_i64()),
            "actual_minutes" => {
                let (o, n) = (old(v).as_i64(), v["new"].as_i64());
                p.add_actual_minutes = Some(
                    o.zip(n)
                        .map(|(o, n)| o - n)
                        .ok_or_else(|| bad("actual_minutes"))?,
                );
            }
            "is_milestone" => {
                p.is_milestone = Some(old(v).as_bool().ok_or_else(|| bad("is_milestone"))?)
            }
            "archived_at" => p.archived = Some(old(v).is_string()),
            "sort_order" => p.sort_order = Some(old(v).as_f64().ok_or_else(|| bad("sort_order"))?),
            "labels" => {
                p.labels_add = strings(&v["removed"])?;
                p.labels_remove = strings(&v["added"])?;
            }
            "dependencies" => {
                p.depends_on_add = deps(&v["removed"])?;
                let readded: Vec<String> = p
                    .depends_on_add
                    .iter()
                    .map(|d| d.task.to_string())
                    .collect();
                // A changed edge is both removed and added; re-adding the old one overwrites it.
                p.depends_on_remove = deps(&v["added"])?
                    .into_iter()
                    .map(|d| d.task)
                    .filter(|k| !readded.contains(&k.to_string()))
                    .collect();
            }
            other => {
                return Err(Error::Internal(format!(
                    "cannot undo a change to {other:?}"
                )));
            }
        }
    }
    Ok(p)
}

fn strings(v: &Value) -> Result<Vec<String>, Error> {
    v.as_array()
        .ok_or_else(|| bad("list"))?
        .iter()
        .map(text)
        .collect()
}

fn deps(v: &Value) -> Result<Vec<DepSpec>, Error> {
    v.as_array()
        .ok_or_else(|| bad("dependency list"))?
        .iter()
        .map(|d| {
            Ok(DepSpec {
                task: TaskKey::parse(&text(&d["task"])?)?,
                dep_type: DepType::parse(&text(&d["type"])?)?,
                lag_days: d["lag_days"].as_i64().ok_or_else(|| bad("lag_days"))?,
            })
        })
        .collect()
}
