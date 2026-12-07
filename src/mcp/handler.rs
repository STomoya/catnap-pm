use std::borrow::Cow;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde::Serialize;
use serde_json::{Value, json};

use crate::core::Error;
use crate::core::auth::Scope;
use crate::core::projects::{self, NewProject};
use crate::core::store::Store;
use crate::mcp::args::{CreateProjectArgs, ListProjectsArgs, parse_args};
use crate::mcp::auth::Caller;
use crate::mcp::catalog::Catalog;
use crate::mcp::classify::Call;
use crate::mcp::errors::tool_error;

/// The MCP tool handler: maps arguments onto core calls and core results onto tool results.
#[derive(Clone)]
pub struct CatnapMcp {
    pub store: Store,
    pub catalog: Arc<Catalog>,
}

impl ServerHandler for CatnapMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(vec![
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2026_07_28,
        ])
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(
            self.catalog.tools().to_vec(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let parts = context.extensions.get::<axum::http::request::Parts>();
        let caller = parts.and_then(|p| p.extensions.get::<Caller>()).cloned();
        let call = parts.and_then(|p| p.extensions.get::<Call>()).cloned();
        let result = match (caller, call) {
            (Some(caller), Some(call)) => match self.recheck(&caller, &call, &request.name) {
                Ok(()) => {
                    let args = Value::Object(request.arguments.unwrap_or_default());
                    self.dispatch(&caller, &request.name, args).await
                }
                Err(e) => Err(e),
            },
            _ => Err(Error::Internal(
                "MCP call reached the handler without a caller or classification".into(),
            )),
        };
        Ok(match result {
            Ok(v) => CallToolResult::structured(v),
            Err(e) => tool_error(&e),
        }
        .into())
    }
}

impl CatnapMcp {
    // Middleware classified the request before parsing; confirm against the parsed request.
    fn recheck(&self, caller: &Caller, call: &Call, name: &str) -> Result<(), Error> {
        if !matches!(call, Call::Tool { name: n, .. } if n == name) {
            return Err(Error::Validation(format!(
                "tool {name} does not match the request's classification"
            )));
        }
        let write = self.catalog.is_write(name).unwrap_or(true);
        if write && caller.scope == Scope::Read {
            return Err(Error::Forbidden);
        }
        Ok(())
    }

    pub async fn dispatch(&self, caller: &Caller, name: &str, args: Value) -> Result<Value, Error> {
        let ctx = &caller.ctx;
        match name {
            "list_projects" => {
                let a: ListProjectsArgs = parse_args(args)?;
                let list = projects::list_projects(&self.store, a.status).await?;
                Ok(json!({"projects": list}))
            }
            "create_project" => {
                let a: CreateProjectArgs = parse_args(args)?;
                let input = NewProject {
                    key: a.key,
                    name: a.name,
                    description: a.description,
                    default_repo: a.default_repo,
                };
                to_value(projects::create_project(&self.store, ctx, input).await?)
            }
            other => Err(Error::Validation(format!(
                "unknown tool {other}; call tools/list for the available tools"
            ))),
        }
    }
}

fn to_value<T: Serialize>(v: T) -> Result<Value, Error> {
    serde_json::to_value(v).map_err(|e| Error::Internal(format!("serializing result: {e}")))
}
