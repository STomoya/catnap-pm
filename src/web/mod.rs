use axum::Router;
use axum::routing::get;

use crate::core::store::Store;

pub fn router(store: Store) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .with_state(store)
}

async fn healthz() -> &'static str {
    "ok"
}
