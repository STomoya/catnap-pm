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
use crate::web::pages::{
    activity, board, calendar, clipboard, docs, gantt, licenses, list, login, notes, projects,
    search, settings, sync, task, today,
};

/// Shared state for the browser routes.
#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub cfg: Arc<Config>,
    /// One global bucket for failed logins (spec 10): behind a proxy every request has the same address.
    pub login_bucket: Arc<Mutex<TokenBucket>>,
    pub syncer: Arc<crate::github::Syncer>,
}

/// The router with GitHub off; the server uses `router_with` and a client built from the config.
pub fn router(store: Store, cfg: &Config) -> Result<Router, Error> {
    let off = crate::github::Client::new("https://api.github.com", None)?;
    let syncer = Arc::new(crate::github::Syncer::new(store.clone(), off, &cfg.github));
    router_with(store, cfg, syncer)
}

pub fn router_with(
    store: Store,
    cfg: &Config,
    syncer: Arc<crate::github::Syncer>,
) -> Result<Router, Error> {
    let github = syncer.client().clone();
    let allowed = Arc::new(cfg.server.allowed_hosts.clone());
    let per_minute = cfg.auth.login_failures_per_minute;
    let st = AppState {
        store: store.clone(),
        cfg: Arc::new(cfg.clone()),
        login_bucket: Arc::new(Mutex::new(TokenBucket::new(per_minute, per_minute))),
        syncer,
    };
    let public = Router::new()
        .route("/healthz", get(healthz))
        .route("/favicon.svg", get(assets::favicon))
        .route("/logo.svg", get(assets::logo))
        .route("/static/{*path}", get(assets::static_file))
        .route("/login", get(login::login_page).post(login::login));
    // Notes and the Clipboard hold personal text: no browser or proxy may keep a copy (spec 5.13).
    let private = Router::new()
        .route("/notes", get(notes::notes_page))
        .route("/ui/notes", post(notes::create))
        .route("/ui/notes/preview", post(notes::preview))
        .route("/ui/notes/{id}", axum::routing::put(notes::update))
        .route("/ui/notes/{id}/archive", post(notes::archive))
        .route("/ui/notes/{id}/restore", post(notes::restore))
        .route(
            "/ui/notes/{id}/versions/{rev}/restore",
            post(notes::restore_version),
        )
        .route("/clipboard", get(clipboard::clipboard_page))
        .route("/ui/clipboard", axum::routing::put(clipboard::save))
        .route("/ui/clipboard/clear", post(clipboard::clear))
        .route("/ui/clipboard/rev", get(clipboard::revision))
        .layer(axum::middleware::map_response(no_store));
    let protected = Router::new()
        .merge(private)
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
        .route("/licenses", get(licenses::licenses))
        .route("/activity", get(activity::activity))
        .route("/p/{key}/docs", get(docs::docs))
        .route("/p/{key}/gantt", get(gantt::gantt_page))
        .route("/p/{key}/calendar", get(calendar::calendar_page))
        .route("/p/{key}/settings", get(projects::settings))
        .route("/ui/projects/{key}", post(projects::save))
        .route("/ui/tasks/{key}/links", post(sync::add_link))
        .route("/ui/links/{id}/remove", post(sync::remove))
        .route("/ui/sync", post(sync::sync_now))
        .route("/today", get(today::today_page))
        .route("/ui/gantt", get(gantt::data))
        .route("/ui/gantt/{key}", axum::routing::patch(gantt::drag))
        .route("/ui/gantt/baseline", post(gantt::baseline))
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
        .nest_service("/mcp", mcp::service(store, cfg, github)?)
        .layer(from_fn(headers::security_headers))
        .layer(from_fn(headers::request_log))
        .layer(from_fn_with_state(allowed, host::check_host)))
}

async fn no_store(mut res: Response) -> Response {
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    res
}

async fn healthz() -> &'static str {
    "ok"
}

async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}
