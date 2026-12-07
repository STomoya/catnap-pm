use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::core::Error;
use crate::core::projects::ProjectStatus;

/// Maps tool arguments onto a typed struct; serde's message names the offending field.
pub fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, Error> {
    serde_json::from_value(args).map_err(|e| Error::Validation(format!("invalid arguments: {e}")))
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
