use rusqlite::{Connection, OptionalExtension, params};

use crate::core::Error;

pub(crate) struct StoredKey {
    pub tool: String,
    pub request_hash: String,
    pub response: String,
    pub created_at: String,
}

pub(crate) fn find(conn: &Connection, actor: &str, key: &str) -> Result<Option<StoredKey>, Error> {
    Ok(conn
        .query_row(
            "SELECT tool, request_hash, response, created_at FROM idempotency_keys
             WHERE actor = ?1 AND key = ?2",
            params![actor, key],
            |r| {
                Ok(StoredKey {
                    tool: r.get(0)?,
                    request_hash: r.get(1)?,
                    response: r.get(2)?,
                    created_at: r.get(3)?,
                })
            },
        )
        .optional()?)
}

pub(crate) struct NewKey<'a> {
    pub actor: &'a str,
    pub key: &'a str,
    pub tool: &'a str,
    pub request_hash: &'a str,
    pub response: &'a str,
    pub created_at: &'a str,
}

/// Inserts the key, replacing an expired row with the same `(actor, key)`.
pub(crate) fn put(conn: &Connection, k: &NewKey) -> Result<(), Error> {
    conn.execute(
        "INSERT OR REPLACE INTO idempotency_keys (actor, key, tool, request_hash, response, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![k.actor, k.key, k.tool, k.request_hash, k.response, k.created_at],
    )?;
    Ok(())
}

pub(crate) fn purge_before(conn: &Connection, cutoff: &str) -> Result<usize, Error> {
    Ok(conn.execute(
        "DELETE FROM idempotency_keys WHERE created_at < ?1",
        [cutoff],
    )?)
}
