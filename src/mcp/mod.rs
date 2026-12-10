pub mod args;
pub mod auth;
pub mod catalog;
pub mod classify;
pub mod errors;
pub mod guard;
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
pub fn service(store: Store, cfg: &Config, github: crate::github::Client) -> Result<Router, Error> {
    let catalog = Arc::new(Catalog::load()?);
    let max_body = usize::try_from(cfg.server.max_body_bytes).unwrap_or(usize::MAX);
    let guard = Arc::new(guard::LoopGuard::new(&cfg.limits));
    let handler = CatnapMcp {
        store: store.clone(),
        catalog: catalog.clone(),
        documents: Arc::new(cfg.documents.clone()),
        guard: guard.clone(),
        github,
    };
    let classify_state = classify::ClassifyState {
        catalog,
        guard,
        max_body,
    };
    let mut sdk = StreamableHttpServerConfig::default();
    sdk.legacy_session_mode = false;
    sdk.json_response = true;
    sdk.allowed_hosts = cfg.server.allowed_hosts.clone();
    sdk.max_request_body_bytes = max_body;
    let svc = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(NeverSessionManager::default()),
        sdk,
    );
    Ok(Router::new()
        .fallback_service(svc)
        .layer(axum::middleware::from_fn_with_state(
            classify_state,
            classify::classify_and_limit,
        ))
        // Added last, so it runs first: classification needs the caller.
        .layer(axum::middleware::from_fn_with_state(
            auth::AuthState::new(store, cfg.auth.token_failures_per_minute),
            auth::require_bearer,
        )))
}
