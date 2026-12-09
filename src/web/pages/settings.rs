use std::time::Instant;

use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::core::Error;
use crate::core::auth::{NewToken, Scope, TokenInfo, create_token, list_tokens, revoke_token};
use crate::core::sessions::check_password;
use crate::web::AppState;
use crate::web::error::{UiError, message_of, status_of};
use crate::web::pages::{Chrome, page};
use crate::web::session::{Hx, Session};

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    chrome: Chrome,
    tokens: Vec<TokenInfo>,
    minted: Option<NewToken>,
    error: Option<String>,
    github_on: bool,
    cursors: Vec<crate::core::sync::Cursor>,
}

async fn render(
    st: &AppState,
    s: &Session,
    headers: &HeaderMap,
    uri: &Uri,
    minted: Option<NewToken>,
    error: Option<String>,
) -> Result<SettingsPage, Error> {
    Ok(SettingsPage {
        chrome: Chrome::load(st, s, headers, "settings", uri.to_string(), None).await?,
        tokens: list_tokens(&st.store, s.user_id).await?,
        minted,
        error,
        github_on: st.syncer.client().enabled(),
        cursors: crate::core::sync::cursors(&st.store).await?,
    })
}

pub async fn settings(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    match render(&st, &s, &headers, &uri, None, None).await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct MintForm {
    name: String,
    scope: String,
    password: String,
}

/// Mints a token after re-checking the password; the plaintext is shown on this one uncached response.
pub async fn mint(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Form(f): Form<MintForm>,
) -> Response {
    match mint_token(&st, &s, f).await {
        Ok(t) => match render(&st, &s, &headers, &uri, Some(t), None).await {
            Ok(p) => {
                let mut r = page(&p);
                r.headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                r
            }
            Err(e) => UiError::new(e, false).into_response(),
        },
        Err(e @ (Error::Validation(_) | Error::RateLimited { .. })) => {
            match render(&st, &s, &headers, &uri, None, Some(message_of(&e))).await {
                Ok(p) => (status_of(&e), page(&p)).into_response(),
                Err(e2) => UiError::new(e2, false).into_response(),
            }
        }
        Err(e) => UiError::new(e, false).into_response(),
    }
}

async fn mint_token(st: &AppState, s: &Session, f: MintForm) -> Result<NewToken, Error> {
    let scope = Scope::parse(&f.scope)
        .map_err(|_| Error::Validation("scope must be read or write".into()))?;
    let limited = st
        .login_bucket
        .lock()
        .ok()
        .and_then(|mut b| b.exhausted(Instant::now()));
    if let Some(retry) = limited {
        return Err(Error::RateLimited {
            retry_after_seconds: retry,
        });
    }
    if let Err(e) = check_password(&st.store, s.user_id, f.password).await {
        if matches!(e, Error::Validation(_))
            && let Ok(mut b) = st.login_bucket.lock()
        {
            let _ = b.take(Instant::now());
        }
        return Err(e);
    }
    create_token(&st.store, s.user_id, f.name.trim(), scope).await
}

pub async fn revoke(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    Path(name): Path<String>,
) -> Response {
    match revoke_token(&st.store, s.user_id, &name).await {
        Ok(()) => Redirect::to("/settings").into_response(),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
