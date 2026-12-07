use axum::Router;
use axum::routing::get;

use crate::config::Config;
use crate::core::Error;
use crate::core::store::Store;
use crate::mcp;

pub fn router(store: Store, cfg: &Config) -> Result<Router, Error> {
    Ok(Router::new()
        .route("/healthz", get(healthz))
        .nest_service("/mcp", mcp::service(store, cfg)?))
}

async fn healthz() -> &'static str {
    "ok"
}
