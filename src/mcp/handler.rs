use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config;
use crate::core::Ctx;
use crate::core::Error;
use crate::core::auth::Scope;
use crate::core::documents::{self, DeleteDoc, WriteDoc};
use crate::core::idempotency::{Idem, Replayable, request_hash};
use crate::core::links;
use crate::core::projects::{self, NewProject};
use crate::core::schedule::{self, ScheduleQuery};
use crate::core::search::{self, SearchQuery};
use crate::core::store::Store;
use crate::core::tasks::{self, NewTask, TaskPatch, TaskQuery};
use crate::core::types::{ProjectKey, TaskKey};
use crate::mcp::args::{
    AddCommentArgs, CreateProjectArgs, CreateTaskArgs, DeleteDocumentArgs, GetScheduleArgs,
    GetTaskArgs, LinkGithubArgs, ListDocumentsArgs, ListProjectsArgs, ListTasksArgs,
    ReadDocumentArgs, SearchArgs, UpdateTaskArgs, WriteDocumentArgs, dep_specs, parse_args,
};
use crate::mcp::auth::Caller;
use crate::mcp::catalog::Catalog;
use crate::mcp::classify::Call;
use crate::mcp::errors::tool_error;
use crate::mcp::guard::LoopGuard;

/// The MCP tool handler: maps arguments onto core calls and core results onto tool results.
#[derive(Clone)]
pub struct CatnapMcp {
    pub store: Store,
    pub catalog: Arc<Catalog>,
    pub documents: Arc<config::Documents>,
    pub guard: Arc<LoopGuard>,
    pub github: crate::github::Client,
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
                    self.guarded(&caller, &request.name, args).await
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

    async fn guarded(&self, caller: &Caller, name: &str, args: Value) -> Result<Value, Error> {
        let actor = caller.ctx.actor.to_string();
        let write = self.catalog.is_write(name).unwrap_or(true);
        let hash = request_hash(name, &args);
        if let Err(e) = self
            .guard
            .before_call(&actor, name, &hash, write, Instant::now())
        {
            tracing::warn!(
                actor,
                tool = name,
                code = e.code(),
                "loop guard rejected a call"
            );
            return Err(e);
        }
        let result = self.dispatch(caller, name, args).await;
        let code = result.as_ref().err().map(Error::code);
        self.guard
            .after_call(&actor, name, &hash, write, code, Instant::now());
        result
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
                let raw = args.clone();
                create_project(&self.store, ctx, parse_args(args)?, &raw).await
            }
            "list_tasks" => {
                let a: ListTasksArgs = parse_args(args)?;
                let q = TaskQuery {
                    filter: a.filter,
                    sort: a.sort,
                    limit: a.limit,
                    cursor: a.cursor,
                };
                to_value(tasks::list_tasks(&self.store, ctx, q).await?)
            }
            "list_documents" => {
                let a: ListDocumentsArgs = parse_args(args)?;
                let p = ProjectKey::parse(&a.project)?;
                let documents =
                    documents::list_documents(&self.store, &p, a.prefix, a.include_archived)
                        .await?;
                Ok(json!({ "documents": documents }))
            }
            "read_document" => {
                let a: ReadDocumentArgs = parse_args(args)?;
                let p = ProjectKey::parse(&a.project)?;
                to_value(documents::read_document(&self.store, &p, a.path, a.revision).await?)
            }
            "write_document" => {
                let a: WriteDocumentArgs = parse_args(args)?;
                let w = WriteDoc {
                    project: ProjectKey::parse(&a.project)?,
                    path: a.path,
                    content: a.content,
                    expected_revision: a.expected_revision,
                    note: a.note,
                };
                to_value(documents::write_document(&self.store, ctx, &self.documents, w).await?)
            }
            "delete_document" => {
                let a: DeleteDocumentArgs = parse_args(args)?;
                let d = DeleteDoc {
                    project: ProjectKey::parse(&a.project)?,
                    path: a.path,
                    expected_revision: a.expected_revision,
                    note: a.note,
                };
                to_value(documents::delete_document(&self.store, ctx, d).await?)
            }
            "search" => {
                let a: SearchArgs = parse_args(args)?;
                let q = SearchQuery {
                    query: a.query,
                    project: a.project.as_deref().map(ProjectKey::parse).transpose()?,
                    include_archived: a.include_archived,
                    limit: a.limit,
                    kinds: a.kinds,
                };
                Ok(json!({ "results": search::search(&self.store, q).await? }))
            }
            "get_task" => get_task(&self.store, parse_args(args)?).await,
            "link_github" => {
                let a: LinkGithubArgs = parse_args(args)?;
                let req = links::LinkRequest {
                    task: TaskKey::parse(&a.task)?,
                    kind: links::LinkKind::parse(&a.kind)?,
                    reference: a.reference,
                    repo: a.repo,
                };
                to_value(links::link_github(&self.store, &self.github, ctx, req).await?)
            }
            "get_schedule" => {
                let a: GetScheduleArgs = parse_args(args)?;
                let q = ScheduleQuery {
                    project: a.project.as_deref().map(ProjectKey::parse).transpose()?,
                    horizon_days: a.horizon_days,
                };
                to_value(schedule::get_schedule(&self.store, ctx, q).await?)
            }
            "create_task" => {
                let raw = args.clone();
                create_task(&self.store, ctx, parse_args(args)?, &raw).await
            }
            "update_task" => update_task(&self.store, ctx, parse_args(args)?).await,
            "add_comment" => {
                let raw = args.clone();
                add_comment(&self.store, ctx, parse_args(args)?, &raw).await
            }
            other => Err(Error::Validation(format!(
                "unknown tool {other}; call tools/list for the available tools"
            ))),
        }
    }
}

async fn get_task(store: &Store, a: GetTaskArgs) -> Result<Value, Error> {
    let key = TaskKey::parse(&a.task)?;
    to_value(tasks::get_task(store, &key, a.comments_limit, a.comments_before).await?)
}

async fn create_project(
    store: &Store,
    ctx: &Ctx,
    a: CreateProjectArgs,
    raw: &Value,
) -> Result<Value, Error> {
    let input = NewProject {
        key: a.key,
        name: a.name,
        description: a.description,
        default_repo: a.default_repo,
    };
    match a.idempotency_key {
        Some(k) => {
            let idem = Idem::new("create_project", k, raw)?;
            replayable(projects::create_project_idem(store, ctx, input, idem).await?)
        }
        None => to_value(projects::create_project(store, ctx, input).await?),
    }
}

async fn create_task(
    store: &Store,
    ctx: &Ctx,
    a: CreateTaskArgs,
    raw: &Value,
) -> Result<Value, Error> {
    let input = NewTask {
        project: ProjectKey::parse(&a.project)?,
        title: a.title,
        body: a.body,
        parent: a.parent.as_deref().map(TaskKey::parse).transpose()?,
        status: a.status,
        priority: a.priority,
        start_date: a.start_date,
        due_date: a.due_date,
        estimate_minutes: a.estimate_minutes,
        is_milestone: a.is_milestone,
        labels: a.labels,
        depends_on: dep_specs(a.depends_on)?,
    };
    match a.idempotency_key {
        Some(k) => {
            let idem = Idem::new("create_task", k, raw)?;
            replayable(tasks::create_task_idem(store, ctx, input, idem).await?)
        }
        None => to_value(tasks::create_task(store, ctx, input).await?),
    }
}

async fn update_task(store: &Store, ctx: &Ctx, a: UpdateTaskArgs) -> Result<Value, Error> {
    let key = TaskKey::parse(&a.task)?;
    let parent = match a.parent {
        Some(Some(p)) => Some(Some(TaskKey::parse(&p)?)),
        Some(None) => Some(None),
        None => None,
    };
    let patch = TaskPatch {
        expected_revision: a.expected_revision,
        title: a.title,
        body: a.body,
        status: a.status,
        priority: a.priority,
        parent,
        start_date: a.start_date,
        due_date: a.due_date,
        baseline_start: None,
        baseline_end: None,
        estimate_minutes: a.estimate_minutes,
        add_actual_minutes: a.add_actual_minutes,
        is_milestone: a.is_milestone,
        archived: a.archived,
        sort_order: None,
        labels_add: a.labels_add,
        labels_remove: a.labels_remove,
        depends_on_add: dep_specs(a.depends_on_add)?,
        depends_on_remove: a
            .depends_on_remove
            .iter()
            .map(|k| TaskKey::parse(k))
            .collect::<Result<_, _>>()?,
        shift_dependents: a.shift_dependents.unwrap_or(false),
        note: a.note,
    };
    to_value(tasks::update_task(store, ctx, &key, patch).await?)
}

async fn add_comment(
    store: &Store,
    ctx: &Ctx,
    a: AddCommentArgs,
    raw: &Value,
) -> Result<Value, Error> {
    let key = TaskKey::parse(&a.task)?;
    match a.idempotency_key {
        Some(k) => {
            let idem = Idem::new("add_comment", k, raw)?;
            replayable(tasks::add_comment_idem(store, ctx, &key, a.body, idem).await?)
        }
        None => to_value(tasks::add_comment(store, ctx, &key, a.body).await?),
    }
}

// A replayed response is the stored one, marked so the agent knows nothing was written now.
fn replayable<T: Serialize>(r: Replayable<T>) -> Result<Value, Error> {
    match r {
        Replayable::Fresh(v) => to_value(v),
        Replayable::Replayed(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("replayed".into(), Value::Bool(true));
            }
            Ok(v)
        }
    }
}

fn to_value<T: Serialize>(v: T) -> Result<Value, Error> {
    serde_json::to_value(v).map_err(|e| Error::Internal(format!("serializing result: {e}")))
}
