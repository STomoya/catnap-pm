pub mod assets;
pub mod error;
pub mod headers;
pub mod host;
pub mod markdown;
pub mod pages;
pub mod session;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use crate::bucket::TokenBucket;
use crate::config::Config;
use crate::core::Error;
use crate::core::store::Store;
use crate::mcp;
use crate::web::pages::{activity, board, docs, list, login, projects, search, settings, task};

/// Shared state for the browser routes.
#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub cfg: Arc<Config>,
    /// One global bucket for failed logins (spec 10): behind a proxy every request has the same address.
    pub login_bucket: Arc<Mutex<TokenBucket>>,
}

pub fn router(store: Store, cfg: &Config) -> Result<Router, Error> {
    let allowed = Arc::new(cfg.server.allowed_hosts.clone());
    let per_minute = cfg.auth.login_failures_per_minute;
    let st = AppState {
        store: store.clone(),
        cfg: Arc::new(cfg.clone()),
        login_bucket: Arc::new(Mutex::new(TokenBucket::new(per_minute, per_minute))),
    };
    let public = Router::new()
        .route("/healthz", get(healthz))
        .route("/favicon.svg", get(assets::favicon))
        .route("/logo.svg", get(assets::logo))
        .route("/static/{*path}", get(assets::static_file))
        .route("/login", get(login::login_page).post(login::login));
    let protected = Router::new()
        .route("/", get(projects::root))
        .route("/projects", get(projects::list).post(projects::create))
        .route("/go", get(projects::go))
        .route("/p/{key}/list", get(list::list))
        .route("/search", get(search::search_page))
        .route("/ui/tasks", post(list::create))
        .route("/ui/tasks/{key}", axum::routing::patch(list::inline_edit))
        .route("/t/{key}", get(task::detail))
        .route("/p/{key}/board", get(board::board_page))
        .route("/ui/tasks/{key}/move", post(board::move_card))
        .route("/ui/filters", post(list::save_filter_route))
        .route("/settings", get(settings::settings))
        .route("/activity", get(activity::activity))
        .route("/p/{key}/docs", get(docs::docs))
        .route("/p/{key}/docs/edit", get(docs::edit))
        .route("/ui/docs/{key}", post(docs::save))
        .route("/ui/docs/{key}/restore", post(docs::restore))
        .route("/ui/docs/{key}/archive", post(docs::archive))
        .route("/ui/events/{id}/undo", post(activity::undo_event))
        .route("/settings/tokens", post(settings::mint))
        .route("/settings/tokens/{name}/revoke", post(settings::revoke))
        .route("/ui/filters/{name}/delete", post(list::delete_filter_route))
        .route("/ui/tasks/{key}/edit", post(task::save))
        .route("/ui/tasks/{key}/comments", post(task::comment))
        .route("/ui/tasks/{key}/archive", post(task::archive))
        .route("/ui/tasks/{key}/unarchive", post(task::unarchive))
        .route("/logout", post(login::logout))
        .route("/ui/theme", post(login::set_theme))
        .fallback(not_found)
        .layer(from_fn_with_state(st.clone(), session::require_csrf))
        .layer(from_fn_with_state(st.clone(), session::require_session));
    Ok(public
        .merge(protected)
        .with_state(st)
        .nest_service("/mcp", mcp::service(store, cfg)?)
        .layer(from_fn(headers::security_headers))
        .layer(from_fn(headers::request_log))
        .layer(from_fn_with_state(allowed, host::check_host)))
}

async fn healthz() -> &'static str {
    "ok"
}

async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}
