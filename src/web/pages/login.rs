use std::time::Instant;

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::core::{Error, sessions};
use crate::web::AppState;
use crate::web::error::{UiError, render_failed};
use crate::web::session::{SESSION_COOKIE, Session, THEME_COOKIE, safe_path, theme};

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage<'a> {
    theme: Option<&'static str>,
    next: &'a str,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct NextQuery {
    next: Option<String>,
}

pub async fn login_page(headers: HeaderMap, Query(q): Query<NextQuery>) -> Response {
    render(
        &headers,
        StatusCode::OK,
        q.next.as_deref().unwrap_or("/"),
        None,
    )
}

#[derive(Deserialize)]
pub struct LoginForm {
    password: String,
    next: Option<String>,
}

pub async fn login(
    State(st): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<LoginForm>,
) -> Response {
    let next = safe_path(f.next.as_deref().unwrap_or("/")).to_string();
    if let Err(retry) = charge_attempt(&st) {
        tracing::warn!("failed logins over the limit");
        let msg = format!("Too many failed attempts. Try again in {retry} seconds.");
        return render(&headers, StatusCode::TOO_MANY_REQUESTS, &next, Some(msg));
    }
    let result = sessions::login(&st.store, f.password, jiff::Timestamp::now()).await;
    if !matches!(result, Err(Error::Validation(_))) {
        refund_attempt(&st);
    }
    match result {
        Ok(s) => {
            let cookie = session_cookie(&s.token, secure(&st), 30 * 24 * 3600);
            redirect(&next, Some(cookie))
        }
        Err(Error::Validation(msg)) => {
            render(&headers, StatusCode::UNPROCESSABLE_ENTITY, &next, Some(msg))
        }
        Err(e) => UiError::new(e, false).into_response(),
    }
}

/// Charges the failed-login bucket before a password check, so parallel attempts cannot all pass a
/// read-only check and each start a ~19 MiB Argon2 verify. `Err` carries the seconds to wait.
pub(crate) fn charge_attempt(st: &AppState) -> Result<(), u64> {
    match st.login_bucket.lock() {
        Ok(mut b) => b.take(Instant::now()),
        Err(_) => Ok(()),
    }
}

/// Only failed attempts count against the limit (spec 10).
pub(crate) fn refund_attempt(st: &AppState) {
    if let Ok(mut b) = st.login_bucket.lock() {
        b.refund();
    }
}

pub async fn logout(State(st): State<AppState>, s: Session) -> Response {
    if let Err(e) = sessions::logout(&st.store, &s.token).await {
        return UiError::new(e, false).into_response();
    }
    redirect("/login", Some(session_cookie("", secure(&st), 0)))
}

#[derive(Deserialize)]
pub struct ThemeForm {
    theme: String,
    back: Option<String>,
}

pub async fn set_theme(Form(f): Form<ThemeForm>) -> Response {
    let back = safe_path(f.back.as_deref().unwrap_or("/"));
    let cookie = match f.theme.as_str() {
        "dark" | "light" => format!(
            "{THEME_COOKIE}={}; Path=/; SameSite=Strict; Max-Age=31536000",
            f.theme
        ),
        "system" => format!("{THEME_COOKIE}=; Path=/; SameSite=Strict; Max-Age=0"),
        _ => {
            let e = Error::Validation("theme must be system, dark or light".into());
            return UiError::new(e, false).into_response();
        }
    };
    redirect(back, Some(cookie))
}

fn render(headers: &HeaderMap, status: StatusCode, next: &str, error: Option<String>) -> Response {
    let t = LoginPage {
        theme: theme(headers),
        next: safe_path(next),
        error,
    };
    match t.render() {
        Ok(html) => (status, axum::response::Html(html)).into_response(),
        Err(e) => render_failed(e),
    }
}

fn secure(st: &AppState) -> bool {
    st.cfg
        .server
        .public_url
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"))
}

fn session_cookie(token: &str, secure: bool, max_age: u64) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}"
    )
}

fn redirect(location: &str, cookie: Option<String>) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(location) {
        h.insert(header::LOCATION, v);
    }
    if let Some(v) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        h.append(header::SET_COOKIE, v);
    }
    res
}
