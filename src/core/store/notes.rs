use rusqlite::{Connection, OptionalExtension, params};

use crate::core::Error;

/// A `notes` row without its tags.
pub(crate) struct NoteRow {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub size: i64,
    pub pinned: bool,
    pub kind: String,
    pub revision: i64,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

const SELECT: &str =
    "SELECT id, title, body, size, pinned, kind, revision, updated_at, archived_at FROM notes";

fn row(r: &rusqlite::Row) -> rusqlite::Result<NoteRow> {
    Ok(NoteRow {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        size: r.get(3)?,
        pinned: r.get(4)?,
        kind: r.get(5)?,
        revision: r.get(6)?,
        updated_at: r.get(7)?,
        archived_at: r.get(8)?,
    })
}

pub(crate) fn get(conn: &Connection, user_id: i64, id: i64) -> Result<Option<NoteRow>, Error> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE user_id = ?1 AND id = ?2"),
            params![user_id, id],
            row,
        )
        .optional()?)
}

pub(crate) fn clipboard(conn: &Connection, user_id: i64) -> Result<Option<NoteRow>, Error> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE user_id = ?1 AND kind = 'clipboard'"),
            [user_id],
            row,
        )
        .optional()?)
}

/// The note (any kind, archived or not) whose title equals `title` case-insensitively.
pub(crate) fn by_title(
    conn: &Connection,
    user_id: i64,
    title: &str,
) -> Result<Option<NoteRow>, Error> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE user_id = ?1 AND title = ?2"),
            params![user_id, title],
            row,
        )
        .optional()?)
}

pub(crate) fn live_count(conn: &Connection, user_id: i64) -> Result<i64, Error> {
    Ok(conn.query_row(
        "SELECT count(*) FROM notes WHERE user_id = ?1 AND kind = 'note' AND archived_at IS NULL",
        [user_id],
        |r| r.get(0),
    )?)
}

pub(crate) fn insert(
    conn: &Connection,
    user_id: i64,
    title: &str,
    body: &str,
    pinned: bool,
) -> Result<i64, Error> {
    Ok(conn.query_row(
        "INSERT INTO notes (user_id, title, body, size, pinned) VALUES (?1, ?2, ?3, length(CAST(?3 AS BLOB)), ?4) RETURNING id",
        params![user_id, title, body, pinned],
        |r| r.get(0),
    )?)
}

/// Overwrites a note, guarded by the revision read in this transaction.
pub(crate) fn update(
    conn: &Connection,
    id: i64,
    revision: i64,
    title: &str,
    body: &str,
    pinned: bool,
) -> Result<bool, Error> {
    Ok(conn.execute(
        "UPDATE notes SET title = ?1, body = ?2, size = length(CAST(?2 AS BLOB)), pinned = ?3,
                revision = revision + 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
          WHERE id = ?4 AND revision = ?5",
        params![title, body, pinned, id, revision],
    )? == 1)
}

pub(crate) fn set_archived(
    conn: &Connection,
    id: i64,
    archived_at: Option<&str>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE notes SET archived_at = ?1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?2",
        params![archived_at, id],
    )?;
    Ok(())
}

pub(crate) fn tags(conn: &Connection, id: i64) -> Result<Vec<String>, Error> {
    let mut st = conn.prepare("SELECT tag FROM note_tags WHERE note_id = ?1 ORDER BY tag")?;
    let rows = st.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn set_tags(conn: &Connection, id: i64, tags: &[String]) -> Result<(), Error> {
    conn.execute("DELETE FROM note_tags WHERE note_id = ?1", [id])?;
    for t in tags {
        conn.execute(
            "INSERT INTO note_tags (note_id, tag) VALUES (?1, ?2)",
            params![id, t],
        )?;
    }
    Ok(())
}

pub(crate) fn insert_version(conn: &Connection, n: &NoteRow) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO note_versions (note_id, revision, title, body, size) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![n.id, n.revision, n.title, n.body, n.size],
    )?;
    Ok(())
}

/// `(revision, title, size, created_at)`, newest first.
pub(crate) fn versions(
    conn: &Connection,
    note_id: i64,
) -> Result<Vec<(i64, String, i64, String)>, Error> {
    let mut st = conn.prepare(
        "SELECT revision, title, size, created_at FROM note_versions WHERE note_id = ?1 ORDER BY revision DESC",
    )?;
    let rows = st.query_map([note_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `(title, body)` of one stored version.
pub(crate) fn version(
    conn: &Connection,
    note_id: i64,
    revision: i64,
) -> Result<Option<(String, String)>, Error> {
    Ok(conn
        .query_row(
            "SELECT title, body FROM note_versions WHERE note_id = ?1 AND revision = ?2",
            params![note_id, revision],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Keeps the newest `keep` versions of a note.
pub(crate) fn keep_newest(conn: &Connection, note_id: i64, keep: u32) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM note_versions WHERE note_id = ?1 AND id NOT IN
           (SELECT id FROM note_versions WHERE note_id = ?1 ORDER BY revision DESC LIMIT ?2)",
        params![note_id, keep],
    )?;
    Ok(())
}

/// Current body plus stored versions of one note, in bytes.
pub(crate) fn note_bytes(conn: &Connection, note_id: i64) -> Result<i64, Error> {
    Ok(conn.query_row(
        "SELECT (SELECT size FROM notes WHERE id = ?1)
              + (SELECT coalesce(sum(size), 0) FROM note_versions WHERE note_id = ?1)",
        [note_id],
        |r| r.get(0),
    )?)
}

/// `(current bodies, stored versions)` of all notes together, in bytes.
pub(crate) fn store_bytes(conn: &Connection) -> Result<(i64, i64), Error> {
    Ok(conn.query_row(
        "SELECT (SELECT coalesce(sum(size), 0) FROM notes), (SELECT coalesce(sum(size), 0) FROM note_versions)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Deletes the oldest version, of one note or of all notes; false when there is none.
pub(crate) fn delete_oldest(conn: &Connection, note_id: Option<i64>) -> Result<bool, Error> {
    Ok(conn.execute(
        "DELETE FROM note_versions WHERE id =
           (SELECT id FROM note_versions WHERE ?1 IS NULL OR note_id = ?1 ORDER BY created_at, id LIMIT 1)",
        [note_id],
    )? == 1)
}

pub(crate) fn delete_versions(conn: &Connection, note_id: i64) -> Result<(), Error> {
    conn.execute("DELETE FROM note_versions WHERE note_id = ?1", [note_id])?;
    Ok(())
}

/// Live or archived notes (never the Clipboard), pinned first then most recently updated.
pub(crate) fn list(
    conn: &Connection,
    user_id: i64,
    archived: bool,
    tag: Option<&str>,
) -> Result<Vec<NoteRow>, Error> {
    let mut st = conn.prepare(&format!(
        "{SELECT} WHERE user_id = ?1 AND kind = 'note' AND (archived_at IS NOT NULL) = ?2
           AND (?3 IS NULL OR id IN (SELECT note_id FROM note_tags WHERE tag = ?3))
         ORDER BY pinned DESC, updated_at DESC, id DESC"
    ))?;
    let rows = st.query_map(params![user_id, archived, tag], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Ids of the user's notes matching an FTS5 query.
pub(crate) fn search_ids(conn: &Connection, user_id: i64, q: &str) -> Result<Vec<i64>, Error> {
    let mut st = conn.prepare(
        "SELECT n.id FROM notes_fts f JOIN notes n ON n.id = f.rowid
          WHERE notes_fts MATCH ?1 AND n.user_id = ?2 AND n.kind = 'note'",
    )?;
    let rows = st.query_map(params![q, user_id], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}
