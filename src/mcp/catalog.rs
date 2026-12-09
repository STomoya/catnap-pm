use std::collections::HashMap;

use rmcp::model::Tool;
use serde_json::Value;

use crate::core::Error;

/// Tools with a handler. The rest of `mcp-tools.json` arrives with later milestones.
pub const IMPLEMENTED: &[&str] = &[
    "list_projects",
    "create_project",
    "list_tasks",
    "get_task",
    "create_task",
    "update_task",
    "add_comment",
    "list_documents",
    "read_document",
    "write_document",
    "delete_document",
    "get_schedule",
    "search",
    "link_github",
];

const TOOLS_JSON: &str = include_str!("../../mcp-tools.json");

/// Tool definitions loaded from `mcp-tools.json`, so the spec and the server cannot drift.
pub struct Catalog {
    advertised: Vec<Tool>,
    read_only: HashMap<String, bool>,
}

impl Catalog {
    pub fn load() -> Result<Catalog, Error> {
        let raw: Value = serde_json::from_str(TOOLS_JSON)
            .map_err(|e| Error::Internal(format!("mcp-tools.json: {e}")))?;
        let entries = raw["tools"].as_array().cloned().unwrap_or_default();
        let read_only = entries
            .iter()
            .filter_map(|t| {
                let name = t["name"].as_str()?.to_string();
                let ro = t["annotations"]["readOnlyHint"].as_bool().unwrap_or(false);
                Some((name, ro))
            })
            .collect();
        let tools: Vec<Tool> = serde_json::from_value(Value::Array(entries))
            .map_err(|e| Error::Internal(format!("mcp-tools.json: {e}")))?;
        let advertised = tools
            .into_iter()
            .filter(|t| IMPLEMENTED.contains(&t.name.as_ref()))
            .collect();
        Ok(Catalog {
            advertised,
            read_only,
        })
    }

    pub fn tools(&self) -> &[Tool] {
        &self.advertised
    }

    /// Whether the tool mutates data; `None` if `mcp-tools.json` does not define it.
    pub fn is_write(&self, name: &str) -> Option<bool> {
        self.read_only.get(name).map(|ro| !ro)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_classifies() {
        let c = Catalog::load().unwrap();
        assert_eq!(c.tools().len(), IMPLEMENTED.len());
        assert_eq!(c.is_write("list_projects"), Some(false));
        assert_eq!(c.is_write("create_project"), Some(true));
        assert_eq!(c.is_write("nope"), None);
    }
}
