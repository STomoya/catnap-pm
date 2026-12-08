use rusqlite::{Connection, params};

use crate::core::Error;

pub(crate) fn upsert(
    conn: &Connection,
    user_id: i64,
    name: &str,
    query: &str,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO saved_filters (user_id, name, query) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id, name) DO UPDATE SET query = excluded.query",
        params![user_id, name, query],
    )?;
    Ok(())
}

pub(crate) fn list(conn: &Connection, user_id: i64) -> Result<Vec<(String, String)>, Error> {
    let mut st =
        conn.prepare("SELECT name, query FROM saved_filters WHERE user_id = ?1 ORDER BY name")?;
    let rows = st.query_map(params![user_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn delete(conn: &Connection, user_id: i64, name: &str) -> Result<bool, Error> {
    Ok(conn.execute(
        "DELETE FROM saved_filters WHERE user_id = ?1 AND name = ?2",
        params![user_id, name],
    )? == 1)
}
