use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{ClientInitializeError, RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, HttpStatusError, StreamableHttpClientTransportConfig, StreamableHttpError,
};
use serde_json::{Map, Value, json};

const MAX_RETRIES: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDoc {
    pub path: String,
    pub revision: i64,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    Conflict {
        current_revision: i64,
        message: String,
    },
    Rejected {
        code: String,
        message: String,
    },
    Stop {
        code: String,
        message: String,
    },
}

impl ToolError {
    pub fn message(&self) -> &str {
        match self {
            ToolError::Conflict { message, .. }
            | ToolError::Rejected { message, .. }
            | ToolError::Stop { message, .. } => message,
        }
    }
}

pub struct DocsClient {
    svc: RunningService<RoleClient, ()>,
}

enum Attempt {
    Done(Result<Value, ToolError>),
    Wait(u64, String),
}

pub fn resolve_token(env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<String> {
    if let Some(t) = env("CATNAP_TOKEN").map(|t| t.trim().to_string())
        && !t.is_empty()
    {
        return Ok(t);
    }
    let file = env("HOME").map(|h| PathBuf::from(h).join(".config/catnap/agent-token"));
    if let Some(t) = file
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| t.trim().to_string())
        && !t.is_empty()
    {
        return Ok(t);
    }
    bail!("no API token: set CATNAP_TOKEN or write one to ~/.config/catnap/agent-token")
}

impl DocsClient {
    pub async fn connect(base_url: &str, token: &str) -> anyhow::Result<DocsClient> {
        let _ = rustls::crypto::CryptoProvider::install_default((*crate::cli::tls::ring()).clone());
        let http = reqwest::Client::builder()
            .user_agent(concat!("catnap/", env!("CARGO_PKG_VERSION")))
            .build()
            .context("building the HTTP client")?;
        let mut cfg = StreamableHttpClientTransportConfig::with_uri(format!(
            "{}/mcp",
            base_url.trim_end_matches('/')
        ));
        cfg.auth_header = Some(token.to_string());
        cfg.allow_stateless = true;
        let transport = StreamableHttpClientTransport::with_client(http, cfg);
        let svc = ().serve(transport).await.map_err(|e| {
            // TransportError does not expose its inner error as a source, so unwrap it by hand.
            let inner = match &e {
                ClientInitializeError::TransportError { error, .. } => unauthorized(error),
                _ => None,
            };
            inner.unwrap_or_else(|| {
                anyhow::Error::new(e).context(format!("connecting to {base_url}/mcp"))
            })
        })?;
        Ok(DocsClient { svc })
    }

    pub async fn list(&self, project: &str) -> anyhow::Result<Vec<RemoteDoc>> {
        let v = self
            .call("list_documents", json!({ "project": project }))
            .await?
            .map_err(|e| anyhow::anyhow!("list_documents: {}", e.message()))?;
        let docs = v["documents"].as_array().cloned().unwrap_or_default();
        docs.iter()
            .map(|d| {
                Ok(RemoteDoc {
                    path: str_field(d, "path")?,
                    revision: int_field(d, "revision")?,
                    size: int_field(d, "size")?,
                })
            })
            .collect()
    }

    pub async fn read(&self, project: &str, path: &str) -> anyhow::Result<(String, i64)> {
        let v = self
            .call("read_document", json!({ "project": project, "path": path }))
            .await?
            .map_err(|e| anyhow::anyhow!("read_document {path}: {}", e.message()))?;
        Ok((str_field(&v, "content")?, int_field(&v, "revision")?))
    }

    pub async fn write(
        &self,
        project: &str,
        path: &str,
        content: &str,
        expected_revision: Option<i64>,
    ) -> anyhow::Result<Result<i64, ToolError>> {
        let mut args = json!({ "project": project, "path": path, "content": content });
        if let Some(r) = expected_revision {
            args["expected_revision"] = json!(r);
        }
        Ok(match self.call("write_document", args).await? {
            Ok(v) => Ok(int_field(&v, "revision")?),
            Err(e) => Err(e),
        })
    }

    async fn call(
        &self,
        tool: &'static str,
        args: Value,
    ) -> anyhow::Result<Result<Value, ToolError>> {
        let Value::Object(args) = args else {
            bail!("tool arguments must be an object");
        };
        let mut last = String::new();
        for _ in 0..=MAX_RETRIES {
            match self.attempt(tool, args.clone()).await? {
                Attempt::Done(r) => return Ok(r),
                Attempt::Wait(secs, msg) => {
                    tracing::info!("{tool}: rate limited, waiting {secs}s");
                    last = msg;
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                }
            }
        }
        bail!("{tool}: still rate limited after {MAX_RETRIES} retries: {last}")
    }

    async fn attempt(
        &self,
        tool: &'static str,
        args: Map<String, Value>,
    ) -> anyhow::Result<Attempt> {
        let params = CallToolRequestParams::new(tool).with_arguments(args);
        match self.svc.call_tool(params).await {
            Ok(r) => Ok(classify(r)),
            Err(e) => match http_429(&e) {
                Some(secs) => Ok(Attempt::Wait(secs, e.to_string())),
                None => Err(unauthorized(&e)
                    .unwrap_or_else(|| anyhow::Error::new(e).context(format!("calling {tool}")))),
            },
        }
    }
}

fn classify(r: CallToolResult) -> Attempt {
    let body = r.structured_content.unwrap_or(Value::Null);
    if r.is_error != Some(true) {
        return Attempt::Done(Ok(body));
    }
    let code = body["error"].as_str().unwrap_or("unknown").to_string();
    let message = body["message"].as_str().unwrap_or(&code).to_string();
    Attempt::Done(Err(match code.as_str() {
        "rate_limited" => {
            let secs = body["retry_after_seconds"].as_u64().unwrap_or(1).max(1);
            return Attempt::Wait(secs, message);
        }
        "conflict" => ToolError::Conflict {
            current_revision: body["current_revision"].as_i64().unwrap_or(0),
            message,
        },
        "loop_detected" | "repeated_errors" => ToolError::Stop { code, message },
        _ => ToolError::Rejected { code, message },
    }))
}

// rmcp nests HTTP failures inside its transport errors, so walk the source chain.
fn in_chain<'a, T: std::error::Error + 'static>(
    e: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    let mut cur = Some(e);
    while let Some(err) = cur {
        if let Some(t) = err.downcast_ref::<T>() {
            return Some(t);
        }
        cur = err.source();
    }
    None
}

fn http_429(e: &(dyn std::error::Error + 'static)) -> Option<u64> {
    // HttpStatus is `#[error(transparent)]`, so the status sits behind the enum, not in the chain.
    let h = match in_chain::<StreamableHttpError<reqwest::Error>>(e) {
        Some(StreamableHttpError::HttpStatus(h)) => Some(h),
        _ => in_chain::<HttpStatusError>(e),
    }
    .filter(|h| h.status == 429)?;
    let secs = h.retry_after.as_deref().and_then(|s| s.trim().parse().ok());
    Some(secs.unwrap_or(1).max(1))
}

fn unauthorized(e: &(dyn std::error::Error + 'static)) -> Option<anyhow::Error> {
    in_chain::<AuthRequiredError>(e)
        .map(|_| anyhow::anyhow!("the server rejected the API token (401 unauthorized)"))
}

fn str_field(v: &Value, k: &str) -> anyhow::Result<String> {
    v[k].as_str()
        .map(str::to_string)
        .with_context(|| format!("server reply has no {k}"))
}

fn int_field(v: &Value, k: &str) -> anyhow::Result<i64> {
    v[k].as_i64()
        .with_context(|| format!("server reply has no {k}"))
}
