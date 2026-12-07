use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::core::Ctx;
use crate::core::Error;
use crate::core::auth::{self, Scope};
use crate::core::store::Store;
use crate::mcp::bucket::TokenBucket;
use crate::mcp::errors::{error_body, json_response};

/// The authenticated caller of an MCP request, set by `require_bearer`.
#[derive(Debug, Clone)]
pub struct Caller {
    pub ctx: Ctx,
    pub scope: Scope,
}

/// Shared state for `require_bearer`: the store and one global bucket for failed token lookups.
#[derive(Clone)]
pub struct AuthState {
    pub store: Store,
    pub failures: Arc<Mutex<TokenBucket>>,
}

impl AuthState {
    pub fn new(store: Store, failures_per_minute: u32) -> AuthState {
        AuthState {
            store,
            failures: Arc::new(Mutex::new(TokenBucket::new(
                failures_per_minute,
                failures_per_minute,
            ))),
        }
    }

    // A failure takes from the global bucket; once it is empty, failures are answered with 429.
    fn reject(&self) -> Response {
        let taken = match self.failures.lock() {
            Ok(mut b) => b.take(Instant::now()),
            Err(_) => Ok(()),
        };
        match taken {
            Ok(()) => unauthorized(),
            Err(retry) => {
                tracing::warn!("failed bearer-token authentications over the limit");
                rate_limited(retry)
            }
        }
    }
}

/// Resolves the bearer token on every request (no cache, so a revoked token stops working at once).
pub async fn require_bearer(
    State(state): State<AuthState>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);
    let Some(token) = token else {
        return state.reject();
    };
    match auth::authenticate_token(&state.store, &token).await {
        Ok(Some((ctx, scope))) => {
            req.extensions_mut().insert(Caller { ctx, scope });
            next.run(req).await
        }
        Ok(None) => state.reject(),
        Err(e) => {
            tracing::error!("token authentication failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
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

fn unauthorized() -> Response {
    let mut resp = json_response(
        StatusCode::UNAUTHORIZED,
        &json!({"error": "unauthorized", "message": "missing, unknown, or revoked bearer token"}),
    );
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    resp
}
