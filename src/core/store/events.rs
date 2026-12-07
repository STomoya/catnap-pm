use rusqlite::{Connection, params};

use crate::core::Error;

pub(crate) struct NewEvent<'a> {
    pub entity_type: &'a str,
    pub entity_id: i64,
    pub action: &'a str,
    pub actor: &'a str,
    pub diff: Option<String>,
    pub note: Option<&'a str>,
}

pub(crate) fn insert(conn: &Connection, e: &NewEvent, tx_id: Option<i64>) -> Result<i64, Error> {
    let id: i64 = conn.query_row(
        "INSERT INTO events (entity_type, entity_id, action, actor, diff, note, tx_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING id",
        params![
            e.entity_type,
            e.entity_id,
            e.action,
            e.actor,
            e.diff,
            e.note,
            tx_id
        ],
        |r| r.get(0),
    )?;
    if tx_id.is_none() {
        conn.execute("UPDATE events SET tx_id = id WHERE id = ?1", [id])?;
    }
    Ok(id)
}
