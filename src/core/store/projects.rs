use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::core::Error;
use crate::core::projects::{Project, ProjectStatus};

const SELECT: &str = "SELECT p.id, p.key, p.name, p.description, p.status, p.default_repo,
       (SELECT count(*) FROM tasks t WHERE t.project_id = p.id AND t.archived_at IS NULL
          AND t.status IN ('todo', 'doing', 'blocked')),
       p.created_at, p.updated_at
  FROM projects p";

pub(crate) fn insert(
    conn: &Connection,
    key: &str,
    name: &str,
    description: &str,
    default_repo: Option<&str>,
) -> Result<i64, Error> {
    Ok(conn.query_row(
        "INSERT INTO projects (key, name, description, default_repo) VALUES (?1, ?2, ?3, ?4) RETURNING id",
        params![key, name, description, default_repo],
        |r| r.get(0),
    )?)
}

pub(crate) fn update(
    conn: &Connection,
    id: i64,
    name: &str,
    description: &str,
    default_repo: Option<&str>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE projects SET name = ?2, description = ?3, default_repo = ?4,
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?1",
        params![id, name, description, default_repo],
    )?;
    Ok(())
}

pub(crate) fn get_by_key(conn: &Connection, key: &str) -> Result<Option<Project>, Error> {
    let row = conn
        .query_row(&format!("{SELECT} WHERE p.key = ?1"), [key], raw_row)
        .optional()?;
    row.map(into_project).transpose()
}

pub(crate) fn list(conn: &Connection, status: ProjectStatus) -> Result<Vec<Project>, Error> {
    let mut st = conn.prepare(&format!("{SELECT} WHERE p.status = ?1 ORDER BY p.key"))?;
    let rows = st.query_map([status.as_str()], raw_row)?;
    rows.map(|r| into_project(r?)).collect()
}

type RawProject = (Project, String);

fn raw_row(r: &Row) -> rusqlite::Result<RawProject> {
    Ok((
        Project {
            id: r.get(0)?,
            key: r.get(1)?,
            name: r.get(2)?,
            description: r.get(3)?,
            status: ProjectStatus::Active,
            default_repo: r.get(5)?,
            open_tasks: r.get(6)?,
            created_at: r.get(7)?,
            updated_at: r.get(8)?,
        },
        r.get(4)?,
    ))
}

fn into_project((mut p, status): RawProject) -> Result<Project, Error> {
    p.status = ProjectStatus::parse(&status)?;
    Ok(p)
}
