pub mod args;
pub mod auth;
pub mod bucket;
pub mod catalog;
pub mod errors;
pub mod handler;

use std::sync::Arc;

use axum::Router;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::config::Config;
use crate::core::Error;
use crate::core::store::Store;
use crate::mcp::catalog::Catalog;
use crate::mcp::handler::CatnapMcp;

/// The `/mcp` endpoint: bearer auth in front of the SDK's stateless Streamable HTTP service.
pub fn service(store: Store, cfg: &Config) -> Result<Router, Error> {
    let handler = CatnapMcp {
        store: store.clone(),
        catalog: Arc::new(Catalog::load()?),
    };
    let mut sdk = StreamableHttpServerConfig::default();
    sdk.legacy_session_mode = false;
    sdk.json_response = true;
    sdk.allowed_hosts = cfg.server.allowed_hosts.clone();
    sdk.max_request_body_bytes = usize::try_from(cfg.server.max_body_bytes).unwrap_or(usize::MAX);
    let svc = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(NeverSessionManager::default()),
        sdk,
    );
    Ok(Router::new()
        .fallback_service(svc)
        .layer(axum::middleware::from_fn_with_state(
            auth::AuthState::new(store, cfg.auth.token_failures_per_minute),
            auth::require_bearer,
        )))
}
