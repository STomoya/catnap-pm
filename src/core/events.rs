use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::core::Error;
use crate::core::store::{self, Store};
use crate::core::types::TaskKey;

/// The `events.diff` object: `{ "field": { "old", "new" } }` plus added/removed lists for collections.
#[derive(Debug, Default, Clone)]
pub struct Diff(Map<String, Value>);

impl Diff {
    /// Records `name` only when `old != new`.
    pub fn field<T: Serialize + PartialEq + ?Sized>(&mut self, name: &str, old: &T, new: &T) {
        if old != new {
            self.0
                .insert(name.to_string(), json!({ "old": old, "new": new }));
        }
    }

    /// Records a collection change; ignored when both lists are empty.
    pub fn added_removed(&mut self, name: &str, added: Vec<Value>, removed: Vec<Value>) {
        if !added.is_empty() || !removed.is_empty() {
            self.0.insert(
                name.to_string(),
                json!({ "added": added, "removed": removed }),
            );
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn to_json(&self) -> String {
        Value::Object(self.0.clone()).to_string()
    }
}

const MAX_EVENTS: u32 = 200;

/// One activity entry; `entity_key` is the task key for task and comment events.
#[derive(Debug, Clone, Serialize)]
pub struct EventRow {
    pub id: i64,
    pub tx_id: Option<i64>,
    pub entity_type: String,
    pub entity_key: Option<String>,
    pub action: String,
    pub actor: String,
    pub diff: Option<Value>,
    pub note: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, Default)]
pub struct EventQuery {
    pub actor: Option<String>,
    pub task: Option<TaskKey>,
    pub before_id: Option<i64>,
    pub limit: u32,
}

impl From<store::events::Row> for EventRow {
    fn from(r: store::events::Row) -> EventRow {
        EventRow {
            id: r.id,
            tx_id: r.tx_id,
            entity_type: r.entity_type,
            entity_key: r.entity_key,
            action: r.action,
            actor: r.actor,
            diff: r.diff.and_then(|d| serde_json::from_str(&d).ok()),
            note: r.note,
            at: r.at,
        }
    }
}

/// The activity feed, newest first.
pub async fn list_events(store: &Store, q: EventQuery) -> Result<Vec<EventRow>, Error> {
    if !(1..=MAX_EVENTS).contains(&q.limit) {
        return Err(Error::Validation(format!(
            "limit must be 1 to {MAX_EVENTS}"
        )));
    }
    store
        .read(move |c| {
            let task_id = match &q.task {
                Some(k) => Some(crate::core::tasks::find_task(c, k)?.id),
                None => None,
            };
            let rows = store::events::list(c, q.actor.as_deref(), task_id, q.before_id, q.limit)?;
            Ok(rows.into_iter().map(EventRow::from).collect())
        })
        .await
}
