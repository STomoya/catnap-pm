use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::core::Ctx;
use crate::core::auth::{self, Scope};
use crate::core::store::Store;
use crate::mcp::errors::json_response;

/// The authenticated caller of an MCP request, set by `require_bearer`.
#[derive(Debug, Clone)]
pub struct Caller {
    pub ctx: Ctx,
    pub scope: Scope,
}

/// Resolves the bearer token on every request (no cache, so a revoked token stops working at once).
pub async fn require_bearer(State(store): State<Store>, mut req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);
    let Some(token) = token else {
        return unauthorized();
    };
    match auth::authenticate_token(&store, &token).await {
        Ok(Some((ctx, scope))) => {
            req.extensions_mut().insert(Caller { ctx, scope });
            next.run(req).await
        }
        Ok(None) => unauthorized(),
        Err(e) => {
            tracing::error!("token authentication failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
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
