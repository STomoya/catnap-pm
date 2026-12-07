use serde::Serialize;
use serde_json::{Map, Value, json};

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
