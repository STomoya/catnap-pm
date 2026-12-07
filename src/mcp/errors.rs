use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rmcp::model::CallToolResult;
use serde_json::{Value, json};

use crate::core::Error;

const INTERNAL_MESSAGE: &str = "internal error; the server log has details";

/// The structured error object agents receive: `{"error": code, "message": ..., extras}`.
pub fn error_body(e: &Error) -> Value {
    let message = match e {
        Error::Internal(detail) => {
            tracing::error!("internal error in MCP call: {detail}");
            INTERNAL_MESSAGE.to_string()
        }
        other => other.to_string(),
    };
    let mut body = json!({"error": e.code(), "message": message});
    match e {
        Error::Conflict {
            current_revision,
            current,
            ..
        } => {
            body["current_revision"] = json!(current_revision);
            body["current"] = current.clone();
        }
        Error::RateLimited {
            retry_after_seconds,
        } => body["retry_after_seconds"] = json!(retry_after_seconds),
        _ => {}
    }
    body
}

/// An HTTP response with a JSON body, for rejections made in middleware before the SDK runs.
pub fn json_response(status: StatusCode, body: &Value) -> Response {
    let mut resp = (status, body.to_string()).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

pub fn rate_limited(retry_after_seconds: u64) -> Response {
    let body = error_body(&Error::RateLimited {
        retry_after_seconds,
    });
    let mut resp = json_response(StatusCode::TOO_MANY_REQUESTS, &body);
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_seconds));
    resp
}

pub fn tool_error(e: &Error) -> CallToolResult {
    CallToolResult::structured_error(error_body(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_error_hides_detail() {
        let b = error_body(&Error::Internal("SQL x".into()));
        assert_eq!(b["error"], "internal");
        assert_eq!(b["message"], INTERNAL_MESSAGE);
        assert!(!b.to_string().contains("SQL"));
    }

    #[test]
    fn conflict_carries_current() {
        let b = error_body(&Error::Conflict {
            message: "changed".into(),
            current_revision: 3,
            current: json!({"key": "CAT-1"}),
        });
        assert_eq!(b["current_revision"], 3);
        assert_eq!(b["current"]["key"], "CAT-1");
    }
}
