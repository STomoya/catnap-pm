use argon2::{ARGON2ID_IDENT, Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::core::store::{self, Store};
use crate::core::types::now_utc;
use crate::core::{Actor, Ctx, Error};

const TOKEN_PREFIX: &str = "catnap_";
const DISPLAY_PREFIX_LEN: usize = 12;
const LAST_USED_RESOLUTION_SECS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Write,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Write => "write",
        }
    }

    pub fn parse(s: &str) -> Result<Scope, Error> {
        match s {
            "read" => Ok(Scope::Read),
            "write" => Ok(Scope::Write),
            _ => Err(Error::Validation(format!(
                "scope must be read or write, got {s:?}"
            ))),
        }
    }
}

/// An API token as listed; never includes the secret.
#[derive(Debug, Clone, Serialize)]
pub struct TokenInfo {
    pub name: String,
    pub prefix: String,
    pub scope: Scope,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
}

/// A freshly minted token. `plaintext` is shown once and never stored.
#[derive(Debug, Clone)]
pub struct NewToken {
    pub plaintext: String,
    pub info: TokenInfo,
}

/// Mints a `catnap_` token for `user_id`; the name becomes the `agent:<name>` actor.
pub async fn create_token(
    store: &Store,
    user_id: i64,
    name: &str,
    scope: Scope,
) -> Result<NewToken, Error> {
    validate_token_name(name)?;
    let plaintext = generate_token()?;
    let hash = sha256_hex(&plaintext);
    let prefix = plaintext[..DISPLAY_PREFIX_LEN].to_string();
    let name = name.to_string();
    let info = store
        .write(&owner(user_id), move |tx| {
            if store::auth::live_token_exists(tx.conn(), &name)? {
                return Err(Error::Validation(format!(
                    "a token named {name:?} already exists; revoke it first or pick another name"
                )));
            }
            store::auth::insert_token(tx.conn(), user_id, &name, &hash, &prefix, scope.as_str())
        })
        .await?;
    Ok(NewToken { plaintext, info })
}

/// Lists the user's tokens, oldest first, including revoked ones.
pub async fn list_tokens(store: &Store, user_id: i64) -> Result<Vec<TokenInfo>, Error> {
    store
        .read(move |c| store::auth::list_tokens(c, user_id))
        .await
}

/// Revokes the user's live token with this name.
pub async fn revoke_token(store: &Store, user_id: i64, name: &str) -> Result<(), Error> {
    let name = name.to_string();
    store
        .write(&owner(user_id), move |tx| {
            if store::auth::revoke(tx.conn(), user_id, &name, &now_utc())? {
                return Ok(());
            }
            Err(Error::NotFound(format!("no live token named {name:?}")))
        })
        .await
}

/// Resolves a bearer token to its actor and scope; `None` if unknown, revoked, or the user is disabled.
pub async fn authenticate_token(
    store: &Store,
    plaintext: &str,
) -> Result<Option<(Ctx, Scope)>, Error> {
    // Lookup by SHA-256 of a 256-bit random token: timing reveals nothing usable about the secret.
    let hash = sha256_hex(plaintext);
    let Some(found) = store
        .read(move |c| store::auth::find_live_token(c, &hash))
        .await?
    else {
        return Ok(None);
    };
    if needs_last_used_update(found.last_used_at.as_deref()) {
        let id = found.id;
        store
            .write(&owner(found.user_id), move |tx| {
                store::auth::touch_token(tx.conn(), id, &now_utc())
            })
            .await?;
    }
    let ctx = Ctx {
        user_id: found.user_id,
        actor: Actor::Agent(found.name),
    };
    Ok(Some((ctx, Scope::parse(&found.scope)?)))
}

/// Hashes a password as an argon2id PHC string.
pub fn hash_password(password: &str) -> Result<String, Error> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| Error::Internal(format!("hashing password: {e}")))
}

/// Checks a password against a PHC string; any malformed hash counts as a mismatch.
pub fn verify_password(password: &str, phc: &str) -> bool {
    PasswordVerifier::<str>::verify_password(&Argon2::default(), password.as_bytes(), phc).is_ok()
}

/// Stores a new password hash for the user.
pub async fn set_password(store: &Store, user_id: i64, phc: String) -> Result<(), Error> {
    validate_phc(&phc)?;
    store
        .write(&owner(user_id), move |tx| {
            store::auth::set_password(tx.conn(), user_id, &phc)
        })
        .await
}

/// Stores the configured hash for the single v1 user only if no password is set yet.
pub async fn bootstrap_password(store: &Store, phc: &str) -> Result<(), Error> {
    validate_phc(phc)?;
    let phc = phc.to_string();
    store
        .write(&owner(1), move |tx| {
            store::auth::set_password_if_unset(tx.conn(), 1, &phc)
        })
        .await
}

fn validate_phc(phc: &str) -> Result<(), Error> {
    // salt and hash are optional in PHC syntax, so a truncated string would parse but never verify.
    match PasswordHash::new(phc) {
        Ok(h)
            if h.algorithm == ARGON2ID_IDENT
                && h.salt.is_some()
                && h.hash.is_some()
                && argon2::Params::try_from(&h).is_ok() =>
        {
            Ok(())
        }
        _ => Err(Error::Validation(
            "password hash must be an argon2id PHC string (generate one with `catnap hash-password`)".into(),
        )),
    }
}

fn validate_token_name(name: &str) -> Result<(), Error> {
    let b = name.as_bytes();
    let ok = (1..=40).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_');
    if ok {
        return Ok(());
    }
    Err(Error::Validation(format!(
        "invalid token name {name:?}: use up to 40 lowercase letters, digits, - and _, starting with a letter or digit"
    )))
}

fn generate_token() -> Result<String, Error> {
    Ok(format!("{TOKEN_PREFIX}{}", random_b64()?))
}

/// 32 random bytes as base64url without padding (43 characters).
pub(crate) fn random_b64() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| Error::Internal(format!("random source: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn needs_last_used_update(last: Option<&str>) -> bool {
    let Some(last) = last.and_then(|l| l.parse::<jiff::Timestamp>().ok()) else {
        return true;
    };
    jiff::Timestamp::now().as_second() - last.as_second() >= LAST_USED_RESOLUTION_SECS
}

// Token and password rows are personal data, so these writes record no events (plan decision 5).
fn owner(user_id: i64) -> Ctx {
    Ctx {
        user_id,
        actor: Actor::Me,
    }
}
