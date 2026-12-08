use axum::body::{Body, to_bytes};
use axum::extract::{FromRequest, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::core::sessions::{self, constant_time_eq};
use crate::core::{Actor, Ctx};
use crate::web::AppState;

pub const SESSION_COOKIE: &str = "catnap_session";
pub const THEME_COOKIE: &str = "catnap_theme";

/// The logged-in browser session, inserted by [`require_session`].
#[derive(Clone)]
pub struct Session {
    pub user_id: i64,
    pub token: String,
    pub csrf: String,
}

impl Session {
    /// Browser requests always act as the owner (spec 3 rule 3).
    pub fn ctx(&self) -> Ctx {
        Ctx {
            user_id: self.user_id,
            actor: Actor::Me,
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Session {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Session>()
            .cloned()
            .ok_or(StatusCode::UNAUTHORIZED)
    }
}

/// Whether the request came from htmx (`HX-Request: true`).
#[derive(Clone, Copy)]
pub struct Hx(pub bool);

impl<S: Send + Sync> FromRequestParts<S> for Hx {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Hx(is_htmx(&parts.headers)))
    }
}

pub fn is_htmx(h: &HeaderMap) -> bool {
    h.get("hx-request").is_some_and(|v| v == "true")
}

pub fn cookie(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

/// The theme the browser chose, if any: only `dark` or `light` are honoured.
pub fn theme(h: &HeaderMap) -> Option<&'static str> {
    match cookie(h, THEME_COOKIE).as_deref() {
        Some("dark") => Some("dark"),
        Some("light") => Some("light"),
        _ => None,
    }
}

/// Requires a live session cookie; bearer tokens are never accepted here (spec 6).
pub async fn require_session(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some(token) = cookie(req.headers(), SESSION_COOKIE) else {
        return unauthenticated(&req);
    };
    match sessions::lookup(&st.store, &token, jiff::Timestamp::now()).await {
        Ok(Some(user)) => {
            let csrf = sessions::csrf_token(&token);
            req.extensions_mut().insert(Session {
                user_id: user.user_id,
                token,
                csrf,
            });
            next.run(req).await
        }
        Ok(None) => unauthenticated(&req),
        Err(e) => {
            tracing::error!("session lookup failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn unauthenticated(req: &Request) -> Response {
    if is_htmx(req.headers()) {
        return (StatusCode::UNAUTHORIZED, [("hx-redirect", "/login")]).into_response();
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let next = req.uri().path_and_query().map_or("/", |p| p.as_str());
    let location = format!("/login?next={}", pct(next));
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(&location) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
}

#[derive(Deserialize)]
struct CsrfField {
    csrf: Option<String>,
}

/// Checks the per-session CSRF token on every state-changing request: `X-CSRF-Token`, or a `csrf` form field.
pub async fn require_csrf(State(st): State<AppState>, req: Request, next: Next) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    let Some(expected) = req.extensions().get::<Session>().map(|s| s.csrf.clone()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let header_ok = req
        .headers()
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| constant_time_eq(v, &expected));
    if header_ok {
        return next.run(req).await;
    }
    let is_form = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/x-www-form-urlencoded"));
    if !is_form {
        return forbidden();
    }
    let (parts, body) = req.into_parts();
    let limit = usize::try_from(st.cfg.server.max_body_bytes).unwrap_or(usize::MAX);
    let Ok(bytes) = to_bytes(body, limit).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let probe = Request::from_parts(parts.clone(), Body::from(bytes.clone()));
    let field_ok = axum::Form::<CsrfField>::from_request(probe, &())
        .await
        .ok()
        .and_then(|f| f.0.csrf)
        .is_some_and(|v| constant_time_eq(&v, &expected));
    if !field_ok {
        return forbidden();
    }
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, "missing or invalid CSRF token").into_response()
}

/// Percent-encodes everything except unreserved characters (RFC 3986).
pub fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A local path to redirect to, or `/` for anything that could leave the site.
/// Browsers drop tabs and newlines inside URLs, so `/\t/evil.example` would become `//evil.example`:
/// control characters, spaces and backslashes are rejected outright.
pub fn safe_path(p: &str) -> &str {
    let clean = !p
        .bytes()
        .any(|b| b.is_ascii_control() || b == b' ' || b == b'\\');
    if clean && p.starts_with('/') && !p.starts_with("//") {
        p
    } else {
        "/"
    }
}
