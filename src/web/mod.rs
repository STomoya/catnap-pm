pub mod assets;
pub mod headers;
pub mod host;

use std::sync::Arc;

use axum::Router;
use axum::routing::get;

use crate::config::Config;
use crate::core::Error;
use crate::core::store::Store;
use crate::mcp;

pub fn router(store: Store, cfg: &Config) -> Result<Router, Error> {
    let allowed = Arc::new(cfg.server.allowed_hosts.clone());
    Ok(Router::new()
        .route("/healthz", get(healthz))
        .route("/favicon.svg", get(assets::favicon))
        .route("/logo.svg", get(assets::logo))
        .route("/static/{*path}", get(assets::static_file))
        .nest_service("/mcp", mcp::service(store, cfg)?)
        .layer(axum::middleware::from_fn(headers::security_headers))
        .layer(axum::middleware::from_fn_with_state(
            allowed,
            host::check_host,
        )))
}

async fn healthz() -> &'static str {
    "ok"
}
