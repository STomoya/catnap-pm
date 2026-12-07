use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{Value, json};

use crate::core::Error;
use crate::core::auth::Scope;
use crate::mcp::auth::Caller;
use crate::mcp::catalog::Catalog;
use crate::mcp::errors::{error_body, json_response, rate_limited};
use crate::mcp::guard::LoopGuard;

/// What a request does, known before the SDK parses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Tool { name: String, write: bool },
    Other { method: String },
}

#[derive(Clone)]
pub struct ClassifyState {
    pub catalog: Arc<Catalog>,
    pub guard: Arc<LoopGuard>,
    pub max_body: usize,
}

/// `2026-07-28` requests are classified from `Mcp-Method`/`Mcp-Name`; older ones from the JSON body.
pub fn classify(headers: &HeaderMap, body: &[u8], catalog: &Catalog) -> Result<Call, String> {
    let version = header(headers, "mcp-protocol-version").unwrap_or_default();
    if version.as_str() >= "2026-07-28" {
        let method = header(headers, "mcp-method").ok_or("missing Mcp-Method header")?;
        if method != "tools/call" {
            return Ok(Call::Other { method });
        }
        let name = header(headers, "mcp-name").ok_or("missing Mcp-Name header")?;
        return Ok(tool(name, catalog));
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| "request body is not valid JSON")?;
    if v.is_array() {
        return Err("JSON-RPC batches are not supported".into());
    }
    let method = v["method"].as_str().unwrap_or_default().to_string();
    match v["params"]["name"].as_str() {
        Some(name) if method == "tools/call" => Ok(tool(name.to_string(), catalog)),
        _ => Ok(Call::Other { method }),
    }
}

// Unknown tools count as writes, so a read token never reaches them.
fn tool(name: String, catalog: &Catalog) -> Call {
    let write = catalog.is_write(&name).unwrap_or(true);
    Call::Tool { name, write }
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// Runs after `require_bearer`: buffers the body, classifies, then applies scope and rate limits.
pub async fn classify_and_limit(
    State(st): State<ClassifyState>,
    req: Request,
    next: Next,
) -> Response {
    let Some(caller) = req.extensions().get::<Caller>().cloned() else {
        return json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &error_body(&Error::Internal(
                "classification ran without a caller".into(),
            )),
        );
    };
    let (mut parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, st.max_body).await else {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            &json!({"error": "validation", "message": format!("request body over {} bytes", st.max_body)}),
        );
    };
    let call = if parts.method == axum::http::Method::POST {
        match classify(&parts.headers, &bytes, &st.catalog) {
            Ok(c) => c,
            Err(msg) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({"error": "validation", "message": msg}),
                );
            }
        }
    } else {
        Call::Other {
            method: parts.method.to_string(),
        }
    };
    let actor = caller.ctx.actor.to_string();
    let write = matches!(call, Call::Tool { write: true, .. });
    tracing::debug!(
        protocol_version = header(&parts.headers, "mcp-protocol-version").as_deref().unwrap_or("-"),
        call = ?call,
        "mcp request"
    );
    if write && caller.scope == Scope::Read {
        return json_response(StatusCode::FORBIDDEN, &error_body(&Error::Forbidden));
    }
    if let Err(retry) = st.guard.check_rate(&actor, write, Instant::now()) {
        tracing::warn!("rate limited {actor}");
        return rate_limited(retry);
    }
    parts.extensions.insert(call);
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn classify_from_headers() {
        let c = Catalog::load().unwrap();
        let h = headers(&[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "list_projects"),
        ]);
        assert_eq!(
            classify(&h, b"not json", &c),
            Ok(Call::Tool {
                name: "list_projects".into(),
                write: false
            })
        );
        let missing = headers(&[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
        ]);
        assert!(classify(&missing, b"{}", &c).is_err());
    }

    #[test]
    fn classify_from_body() {
        let c = Catalog::load().unwrap();
        let h = headers(&[("mcp-protocol-version", "2025-11-25")]);
        let body =
            br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_project"}}"#;
        assert_eq!(
            classify(&h, body, &c),
            Ok(Call::Tool {
                name: "create_project".into(),
                write: true
            })
        );
        let list = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        assert_eq!(
            classify(&h, list, &c),
            Ok(Call::Other {
                method: "tools/list".into()
            })
        );
    }

    #[test]
    fn batch_rejected() {
        let c = Catalog::load().unwrap();
        assert!(classify(&HeaderMap::new(), b"[]", &c).is_err());
    }

    #[test]
    fn unknown_tool_is_write() {
        let c = Catalog::load().unwrap();
        let body = br#"{"method":"tools/call","params":{"name":"drop_everything"}}"#;
        assert_eq!(
            classify(&HeaderMap::new(), body, &c),
            Ok(Call::Tool {
                name: "drop_everything".into(),
                write: true
            })
        );
    }
}
