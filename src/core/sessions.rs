//! Browser sessions (spec 10). Rows are personal data, so these writes record no events (spec 3 rule 2).

use jiff::{SignedDuration, Timestamp};

use crate::core::auth::{random_b64, sha256_hex, verify_password};
use crate::core::store::{self, Store};
use crate::core::types::utc_string;
use crate::core::{Actor, Ctx, Error};

const LIFETIME: SignedDuration = SignedDuration::from_hours(30 * 24);
const EXTEND_AFTER: SignedDuration = SignedDuration::from_hours(1);
// v1 has a single user; the login form has only a password field (spec 10).
const OWNER: i64 = 1;

pub struct NewSession {
    pub token: String,
    pub user_id: i64,
}

// Hand-written so the session secret can never reach a log through `{:?}`.
impl std::fmt::Debug for NewSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewSession")
            .field("user_id", &self.user_id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionUser {
    pub user_id: i64,
}

/// Verifies the owner's password and opens a session that expires after 30 days of inactivity.
pub async fn login(store: &Store, password: String, now: Timestamp) -> Result<NewSession, Error> {
    check_password(store, OWNER, password).await?;
    let token = random_b64()?;
    let hash = sha256_hex(&token);
    let (created, expires) = (utc_string(now), utc_string(now + LIFETIME));
    store
        .write(&owner(), move |tx| {
            store::sessions::insert(tx.conn(), OWNER, &hash, &created, &expires)
        })
        .await?;
    Ok(NewSession {
        token,
        user_id: OWNER,
    })
}

/// Resolves a session token; extends its expiry at most once an hour.
pub async fn lookup(
    store: &Store,
    token: &str,
    now: Timestamp,
) -> Result<Option<SessionUser>, Error> {
    let hash = sha256_hex(token);
    let now_s = utc_string(now);
    let found = {
        let (hash, now_s) = (hash.clone(), now_s.clone());
        store
            .read(move |c| store::sessions::find_live(c, &hash, &now_s))
            .await?
    };
    let Some(found) = found else {
        return Ok(None);
    };
    let stale = found
        .last_seen_at
        .parse::<Timestamp>()
        .map_or(true, |seen| now.duration_since(seen) > EXTEND_AFTER);
    if stale {
        let expires = utc_string(now + LIFETIME);
        store
            .write(&owner(), move |tx| {
                store::sessions::touch(tx.conn(), found.id, &now_s, &expires)
            })
            .await?;
    }
    Ok(Some(SessionUser {
        user_id: found.user_id,
    }))
}

pub async fn logout(store: &Store, token: &str) -> Result<(), Error> {
    let hash = sha256_hex(token);
    store
        .write(&owner(), move |tx| {
            store::sessions::delete(tx.conn(), &hash)
        })
        .await
}

/// Deletes expired sessions; returns how many.
pub async fn purge_expired(store: &Store, now: Timestamp) -> Result<usize, Error> {
    let now = utc_string(now);
    store
        .write(&owner(), move |tx| {
            store::sessions::purge_before(tx.conn(), &now)
        })
        .await
}

/// The per-session CSRF token: derived from the session secret, so nothing extra is stored.
pub fn csrf_token(session_token: &str) -> String {
    sha256_hex(&format!("csrf:{session_token}"))
}

/// Compares secrets without an early exit on the first differing byte.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn owner() -> Ctx {
    Ctx {
        user_id: OWNER,
        actor: Actor::Me,
    }
}

/// Re-checks a user's password, e.g. before minting a token (spec 10); `Validation` when wrong.
pub async fn check_password(store: &Store, user_id: i64, password: String) -> Result<(), Error> {
    let phc = store
        .read(move |c| store::sessions::password_hash(c, user_id))
        .await?
        .ok_or_else(|| {
            Error::Validation(
                "login is disabled until a password is set with `catnap set-password`".into(),
            )
        })?;
    let ok = tokio::task::spawn_blocking(move || verify_password(&password, &phc))
        .await
        .map_err(|e| Error::Internal(format!("password check: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(Error::Validation("wrong password".into()))
    }
}
