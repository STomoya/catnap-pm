use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::core::Error;
use crate::core::auth::{Scope, TokenInfo};

pub(crate) struct LiveToken {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub scope: String,
    pub last_used_at: Option<String>,
}

const TOKEN_COLUMNS: &str = "name, token_prefix, scope, created_at, last_used_at, revoked_at";

pub(crate) fn live_token_exists(conn: &Connection, name: &str) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM api_tokens WHERE name = ?1 AND revoked_at IS NULL)",
        [name],
        |r| r.get(0),
    )?)
}

pub(crate) fn insert_token(
    conn: &Connection,
    user_id: i64,
    name: &str,
    hash: &str,
    prefix: &str,
    scope: &str,
) -> Result<TokenInfo, Error> {
    conn.query_row(
        &format!(
            "INSERT INTO api_tokens (user_id, name, token_hash, token_prefix, scope)
             VALUES (?1, ?2, ?3, ?4, ?5) RETURNING {TOKEN_COLUMNS}"
        ),
        params![user_id, name, hash, prefix, scope],
        token_info,
    )
    .map_err(Error::from)
    .and_then(into_info)
}

pub(crate) fn list_tokens(conn: &Connection, user_id: i64) -> Result<Vec<TokenInfo>, Error> {
    let mut st = conn.prepare(&format!(
        "SELECT {TOKEN_COLUMNS} FROM api_tokens WHERE user_id = ?1 ORDER BY created_at, id"
    ))?;
    let rows = st.query_map([user_id], token_info)?;
    rows.map(|r| into_info(r?)).collect()
}

pub(crate) fn revoke(
    conn: &Connection,
    user_id: i64,
    name: &str,
    now: &str,
) -> Result<bool, Error> {
    Ok(conn.execute(
        "UPDATE api_tokens SET revoked_at = ?3 WHERE user_id = ?1 AND name = ?2 AND revoked_at IS NULL",
        params![user_id, name, now],
    )? == 1)
}

pub(crate) fn find_live_token(conn: &Connection, hash: &str) -> Result<Option<LiveToken>, Error> {
    Ok(conn
        .query_row(
            "SELECT t.id, t.user_id, t.name, t.scope, t.last_used_at
               FROM api_tokens t JOIN users u ON u.id = t.user_id
              WHERE t.token_hash = ?1 AND t.revoked_at IS NULL AND u.disabled_at IS NULL",
            [hash],
            |r| {
                Ok(LiveToken {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    name: r.get(2)?,
                    scope: r.get(3)?,
                    last_used_at: r.get(4)?,
                })
            },
        )
        .optional()?)
}

pub(crate) fn touch_token(conn: &Connection, id: i64, now: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE api_tokens SET last_used_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

pub(crate) fn set_password(conn: &Connection, user_id: i64, phc: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE users SET password_hash = ?2 WHERE id = ?1",
        params![user_id, phc],
    )?;
    Ok(())
}

pub(crate) fn set_password_if_unset(
    conn: &Connection,
    user_id: i64,
    phc: &str,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE users SET password_hash = ?2 WHERE id = ?1 AND password_hash IS NULL",
        params![user_id, phc],
    )?;
    Ok(())
}

struct RawToken {
    info: TokenInfo,
    scope: String,
}

fn token_info(r: &Row) -> rusqlite::Result<RawToken> {
    Ok(RawToken {
        info: TokenInfo {
            name: r.get(0)?,
            prefix: r.get(1)?,
            scope: Scope::Read,
            created_at: r.get(3)?,
            last_used_at: r.get(4)?,
            revoked_at: r.get(5)?,
        },
        scope: r.get(2)?,
    })
}

fn into_info(raw: RawToken) -> Result<TokenInfo, Error> {
    Ok(TokenInfo {
        scope: Scope::parse(&raw.scope).map_err(|e| Error::Internal(e.to_string()))?,
        ..raw.info
    })
}

pub(crate) fn user_timezone(conn: &Connection, user_id: i64) -> Result<String, Error> {
    Ok(
        conn.query_row("SELECT timezone FROM users WHERE id = ?1", [user_id], |r| {
            r.get(0)
        })?,
    )
}
