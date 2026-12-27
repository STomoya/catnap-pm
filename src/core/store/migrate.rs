use rusqlite::{Connection, TransactionBehavior};

use crate::core::Error;

const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../../../migrations/0001_init.sql")),
    (
        2,
        include_str!("../../../migrations/0002_sha256_commit_links.sql"),
    ),
];

pub(crate) fn migrate(conn: &mut Connection, first_run_timezone: &str) -> Result<u32, Error> {
    let latest = MIGRATIONS.last().map_or(0, |m| m.0);
    check_not_newer(current_version(conn)?, latest)?;
    for &(version, sql) in MIGRATIONS {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Re-read inside the write lock: another process may have migrated while we waited.
        if current_version(&tx)? >= version {
            continue;
        }
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT OR IGNORE INTO schema_migrations(version) VALUES (?1)",
            [version],
        )?;
        if version == 1 {
            tx.execute(
                "UPDATE users SET timezone = ?1 WHERE id = 1",
                [first_run_timezone],
            )?;
        }
        tx.commit()?;
    }
    Ok(latest)
}

fn check_not_newer(current: u32, latest: u32) -> Result<(), Error> {
    if current > latest {
        return Err(Error::Internal(format!(
            "database version {current} is newer than this binary (max {latest}); upgrade catnap"
        )));
    }
    Ok(())
}

fn current_version(conn: &Connection) -> Result<u32, Error> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    Ok(conn.query_row(
        "SELECT coalesce(max(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?)
}
