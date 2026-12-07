use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::core::Error;
use crate::core::projects::ProjectStatus;
use crate::core::search::Kind;
use crate::core::tasks::{Sort, TaskFilter};
use crate::core::types::{Status, deserialize_some};

/// Maps tool arguments onto a typed struct. Errors name the offending argument.
pub fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, Error> {
    match serde_json::from_value::<T>(args.clone()) {
        Ok(v) => Ok(v),
        Err(e) => {
            let msg = e.to_string();
            // serde already names the field in these; the culprit search would blame another key.
            if msg.starts_with("missing field") || msg.starts_with("unknown field") {
                return Err(Error::Validation(format!("invalid arguments: {msg}")));
            }
            Err(Error::Validation(match culprit::<T>(&args) {
                Some(k) => format!("invalid argument `{k}`: {msg}"),
                None => format!("invalid arguments: {msg}"),
            }))
        }
    }
}

// serde_json's type errors carry no field path; find the key whose removal fixes (or only
// un-satisfies) the parse. Runs on the error path only, over a handful of keys.
fn culprit<T: DeserializeOwned>(args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    obj.keys()
        .find(|k| {
            let mut rest = obj.clone();
            rest.remove(k.as_str());
            match serde_json::from_value::<T>(Value::Object(rest)) {
                Ok(_) => true,
                Err(e) => e.to_string().contains(&format!("missing field `{k}`")),
            }
        })
        .cloned()
}

/// Dependency arguments are part of the schema but only take effect in a later milestone.
pub fn reject_dependencies(field: &str, v: &Option<Value>) -> Result<(), Error> {
    match v {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(a)) if a.is_empty() => Ok(()),
        Some(_) => Err(Error::Validation(format!(
            "{field}: task dependencies arrive in a later version of this server"
        ))),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListProjectsArgs {
    #[serde(default = "active")]
    pub status: ProjectStatus,
}

fn active() -> ProjectStatus {
    ProjectStatus::Active
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateProjectArgs {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub default_repo: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetTaskArgs {
    pub task: String,
    #[serde(default = "ten")]
    pub comments_limit: u32,
    pub comments_before: Option<i64>,
}

fn ten() -> u32 {
    10
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTaskArgs {
    pub project: String,
    pub title: String,
    pub body: Option<String>,
    pub parent: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<u8>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub estimate_minutes: Option<i64>,
    pub is_milestone: Option<bool>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub depends_on: Option<Value>,
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateTaskArgs {
    pub task: String,
    pub expected_revision: Option<i64>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<u8>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub parent: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub start_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub due_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub estimate_minutes: Option<Option<i64>>,
    pub add_actual_minutes: Option<i64>,
    pub is_milestone: Option<bool>,
    pub archived: Option<bool>,
    #[serde(default)]
    pub labels_add: Vec<String>,
    #[serde(default)]
    pub labels_remove: Vec<String>,
    pub depends_on_add: Option<Value>,
    pub depends_on_remove: Option<Value>,
    pub shift_dependents: Option<bool>,
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddCommentArgs {
    pub task: String,
    pub body: String,
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListTasksArgs {
    #[serde(default)]
    pub filter: TaskFilter,
    #[serde(default)]
    pub sort: Sort,
    #[serde(default = "fifty")]
    pub limit: u32,
    pub cursor: Option<String>,
}

fn fifty() -> u32 {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListDocumentsArgs {
    pub project: String,
    pub prefix: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadDocumentArgs {
    pub project: String,
    pub path: String,
    pub revision: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteDocumentArgs {
    pub project: String,
    pub path: String,
    pub content: String,
    pub expected_revision: Option<i64>,
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteDocumentArgs {
    pub project: String,
    pub path: String,
    pub expected_revision: Option<i64>,
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchArgs {
    pub query: String,
    pub project: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default = "twenty")]
    pub limit: u32,
    #[serde(default)]
    pub kinds: Vec<Kind>,
}

fn twenty() -> u32 {
    20
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_field_names_the_missing_one() {
        let e = parse_args::<CreateTaskArgs>(json!({"project": "CAT"}))
            .err()
            .unwrap();
        let msg = e.to_string();
        assert!(msg.contains("`title`"), "{msg}");
        assert!(!msg.contains("argument `project`"), "{msg}");
    }

    #[test]
    fn wrong_type_still_names_the_field() {
        let e = parse_args::<CreateTaskArgs>(json!({"project": "CAT", "title": 3}))
            .err()
            .unwrap();
        assert!(e.to_string().contains("`title`"), "{e}");
    }
}
