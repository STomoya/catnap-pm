use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::core::Error;

pub(crate) struct DocRow {
    pub id: i64,
    pub path: String,
    pub content: String,
    pub size: i64,
    pub revision: i64,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

const SELECT: &str =
    "SELECT id, path, content, size, revision, updated_at, archived_at FROM documents";

fn row(r: &Row) -> rusqlite::Result<DocRow> {
    Ok(DocRow {
        id: r.get(0)?,
        path: r.get(1)?,
        content: r.get(2)?,
        size: r.get(3)?,
        revision: r.get(4)?,
        updated_at: r.get(5)?,
        archived_at: r.get(6)?,
    })
}

pub(crate) fn find(
    conn: &Connection,
    project_id: i64,
    path: &str,
) -> Result<Option<DocRow>, Error> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE project_id = ?1 AND path = ?2"),
            params![project_id, path],
            row,
        )
        .optional()?)
}

/// An existing path (archived included, other than `path` itself) that would collide with `path`
/// on a case-insensitive filesystem: same path in another letter case, or a file/directory clash.
pub(crate) fn colliding_path(
    conn: &Connection,
    project_id: i64,
    path: &str,
) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT path FROM documents
              WHERE project_id = ?1 AND path <> ?2 AND (
                lower(path) = lower(?2)
                OR lower(substr(path, 1, length(?2) + 1)) = lower(?2) || '/'
                OR lower(substr(?2, 1, length(path) + 1)) = lower(path) || '/')
              ORDER BY path LIMIT 1",
            params![project_id, path],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn live_count(conn: &Connection, project_id: i64) -> Result<i64, Error> {
    Ok(conn.query_row(
        "SELECT count(*) FROM documents WHERE project_id = ?1 AND archived_at IS NULL",
        [project_id],
        |r| r.get(0),
    )?)
}

pub(crate) fn insert(
    conn: &Connection,
    project_id: i64,
    path: &str,
    content: &str,
    size: i64,
) -> Result<i64, Error> {
    Ok(conn.query_row(
        "INSERT INTO documents (project_id, path, content, size) VALUES (?1, ?2, ?3, ?4) RETURNING id",
        params![project_id, path, content, size],
        |r| r.get(0),
    )?)
}

pub(crate) fn set_content(
    conn: &Connection,
    id: i64,
    content: &str,
    size: i64,
    revision: i64,
    now: &str,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE documents SET content = ?2, size = ?3, revision = ?4, updated_at = ?5 WHERE id = ?1",
        params![id, content, size, revision, now],
    )?;
    Ok(())
}

pub(crate) fn set_archived(
    conn: &Connection,
    id: i64,
    archived_at: Option<&str>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE documents SET archived_at = ?2 WHERE id = ?1",
        params![id, archived_at],
    )?;
    Ok(())
}

pub(crate) fn insert_version(conn: &Connection, doc: &DocRow, actor: &str) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO document_versions (document_id, revision, content, size, actor)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![doc.id, doc.revision, doc.content, doc.size, actor],
    )?;
    Ok(())
}

/// `(version id, size)` of a document's stored versions, newest first.
pub(crate) fn versions(conn: &Connection, doc_id: i64) -> Result<Vec<(i64, i64)>, Error> {
    let mut st = conn.prepare(
        "SELECT id, size FROM document_versions WHERE document_id = ?1 ORDER BY revision DESC",
    )?;
    let rows = st.query_map([doc_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn delete_version(conn: &Connection, version_id: i64) -> Result<(), Error> {
    conn.execute("DELETE FROM document_versions WHERE id = ?1", [version_id])?;
    Ok(())
}

/// Current content plus stored versions of every document in the project, archived included.
pub(crate) fn project_bytes(conn: &Connection, project_id: i64) -> Result<i64, Error> {
    Ok(conn.query_row(
        "SELECT (SELECT coalesce(sum(size), 0) FROM documents WHERE project_id = ?1)
              + (SELECT coalesce(sum(v.size), 0) FROM document_versions v
                   JOIN documents d ON d.id = v.document_id WHERE d.project_id = ?1)",
        [project_id],
        |r| r.get(0),
    )?)
}

/// The project's oldest stored version, if any: `(version id, size)`.
pub(crate) fn oldest_version(
    conn: &Connection,
    project_id: i64,
) -> Result<Option<(i64, i64)>, Error> {
    Ok(conn
        .query_row(
            "SELECT v.id, v.size FROM document_versions v JOIN documents d ON d.id = v.document_id
              WHERE d.project_id = ?1 ORDER BY v.created_at, v.id LIMIT 1",
            [project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// `(content, size, created_at)` of a stored version.
pub(crate) fn version(
    conn: &Connection,
    doc_id: i64,
    revision: i64,
) -> Result<Option<(String, i64, String)>, Error> {
    Ok(conn
        .query_row(
            "SELECT content, size, created_at FROM document_versions WHERE document_id = ?1 AND revision = ?2",
            params![doc_id, revision],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

/// Documents under `prefix` (case-sensitive), ordered by path, without content.
pub(crate) fn list(
    conn: &Connection,
    project_id: i64,
    prefix: &str,
    include_archived: bool,
) -> Result<Vec<DocRow>, Error> {
    let mut st = conn.prepare(
        "SELECT id, path, '', size, revision, updated_at, archived_at FROM documents
          WHERE project_id = ?1 AND substr(path, 1, length(?2)) = ?2
            AND (?3 OR archived_at IS NULL)
          ORDER BY path",
    )?;
    let rows = st.query_map(params![project_id, prefix, include_archived], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn by_id(conn: &Connection, project_id: i64, id: i64) -> Result<Option<DocRow>, Error> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE project_id = ?1 AND id = ?2"),
            params![project_id, id],
            row,
        )
        .optional()?)
}

/// `(revision, size, actor, created_at)` of a document's stored versions, newest first.
pub(crate) fn history(
    conn: &Connection,
    doc_id: i64,
) -> Result<Vec<(i64, i64, String, String)>, Error> {
    let mut st = conn.prepare(
        "SELECT revision, size, actor, created_at FROM document_versions
          WHERE document_id = ?1 ORDER BY revision DESC",
    )?;
    let rows = st.query_map([doc_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
