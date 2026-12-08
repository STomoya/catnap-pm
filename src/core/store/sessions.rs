use rusqlite::{Connection, OptionalExtension, params};

use crate::core::Error;

pub(crate) struct LiveSession {
    pub id: i64,
    pub user_id: i64,
    pub last_seen_at: String,
}

pub(crate) fn password_hash(conn: &Connection, user_id: i64) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT password_hash FROM users WHERE id = ?1 AND disabled_at IS NULL",
            [user_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

pub(crate) fn insert(
    conn: &Connection,
    user_id: i64,
    hash: &str,
    now: &str,
    expires: &str,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO sessions (user_id, token_hash, created_at, last_seen_at, expires_at)
         VALUES (?1, ?2, ?3, ?3, ?4)",
        params![user_id, hash, now, expires],
    )?;
    Ok(())
}

pub(crate) fn find_live(
    conn: &Connection,
    hash: &str,
    now: &str,
) -> Result<Option<LiveSession>, Error> {
    Ok(conn
        .query_row(
            "SELECT s.id, s.user_id, s.last_seen_at FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled_at IS NULL",
            params![hash, now],
            |r| {
                Ok(LiveSession {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    last_seen_at: r.get(2)?,
                })
            },
        )
        .optional()?)
}

pub(crate) fn touch(conn: &Connection, id: i64, now: &str, expires: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE sessions SET last_seen_at = ?2, expires_at = ?3 WHERE id = ?1",
        params![id, now, expires],
    )?;
    Ok(())
}

pub(crate) fn delete(conn: &Connection, hash: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM sessions WHERE token_hash = ?1", [hash])?;
    Ok(())
}

pub(crate) fn purge_before(conn: &Connection, now: &str) -> Result<usize, Error> {
    Ok(conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?)
}
