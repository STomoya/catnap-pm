//! The only module that contains SQL.

pub(crate) mod auth;
pub(crate) mod comments;
pub(crate) mod deps;
pub(crate) mod documents;
pub(crate) mod events;
pub(crate) mod filter;
pub(crate) mod filters;
pub(crate) mod fts;
pub(crate) mod idempotency;
pub(crate) mod labels;
pub(crate) mod links;
mod migrate;
pub(crate) mod notes;
pub(crate) mod projects;
pub(crate) mod schedule;
pub(crate) mod search;
pub(crate) mod sessions;
pub(crate) mod sync;
pub(crate) mod tasks;

use std::fs::{DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::core::events::Diff;
use crate::core::{Ctx, Error};

const READERS: usize = 2;
const BACKUP_BUSY_RETRIES: u32 = 500;

/// Options for [`Store::open`].
pub struct OpenOpts {
    /// Stored as the user's time zone only when the database is created.
    pub first_run_timezone: String,
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// Handle to the database: one writer thread plus a small read-only pool.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    writer: Mutex<Option<mpsc::Sender<Job>>>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicUsize,
}

impl Store {
    /// Opens (creating if needed) the database at `path` and applies pending migrations.
    pub fn open(path: &Path, opts: OpenOpts) -> Result<Store, Error> {
        create_private_file(path)?;
        let mut writer = Connection::open(path)?;
        configure(&writer)?;
        migrate::migrate(&mut writer, &opts.first_run_timezone)?;
        let _: String = writer.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        let readers = (0..READERS)
            .map(|_| open_reader(path).map(Mutex::new))
            .collect::<Result<Vec<_>, _>>()?;
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("catnap-writer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job(&mut writer);
                }
            })?;
        Ok(Store {
            inner: Arc::new(Inner {
                writer: Mutex::new(Some(tx)),
                readers,
                next_reader: AtomicUsize::new(0),
            }),
        })
    }
}

impl Store {
    /// [`Store::open`] off the async runtime: opening may wait on another process's write lock.
    pub async fn open_async(path: PathBuf, opts: OpenOpts) -> Result<Store, Error> {
        tokio::task::spawn_blocking(move || Store::open(&path, opts))
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
    }

    /// Runs `f` on the writer thread inside one `BEGIN IMMEDIATE` transaction.
    /// Commits on `Ok`, rolls back on `Err`.
    pub async fn write<T, F>(&self, ctx: &Ctx, f: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&mut Tx) -> Result<T, Error> + Send + 'static,
    {
        let actor = ctx.actor.to_string();
        let (reply, rx) = tokio::sync::oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let _ = reply.send(run_tx(conn, actor, f));
        });
        let sender = self
            .inner
            .writer
            .lock()
            .ok()
            .and_then(|w| w.clone())
            .ok_or_else(|| Error::Internal("writer stopped".into()))?;
        sender
            .send(job)
            .map_err(|_| Error::Internal("writer stopped".into()))?;
        rx.await
            .map_err(|_| Error::Internal("writer dropped the request".into()))?
    }

    /// Runs `f` on a read-only connection off the async runtime.
    pub async fn read<T, F>(&self, f: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
    {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let i = inner.next_reader.fetch_add(1, Ordering::Relaxed) % inner.readers.len();
            let conn = inner.readers[i]
                .lock()
                .map_err(|_| Error::Internal("reader lock poisoned".into()))?;
            f(&conn)
        })
        .await
        .map_err(|e| Error::Internal(e.to_string()))?
    }
}

impl Store {
    /// Writes a consistent copy of the database to `dest` with mode 0600; refuses an existing path.
    pub async fn backup_to(&self, dest: &Path) -> Result<(), Error> {
        let dest = dest.to_path_buf();
        self.read(move |src| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&dest)
                .map_err(|e| {
                    Error::Internal(format!("creating backup file {}: {e}", dest.display()))
                })?;
            remove_on_error(copy_database(src, &dest), &dest)
        })
        .await
    }
}

// One step copies every page from a single snapshot, so concurrent writes cannot restart the copy.
// rusqlite's run_to_completion panics on -1 pages, hence the manual step loop.
fn copy_database(src: &Connection, dest: &Path) -> Result<(), Error> {
    use rusqlite::backup::{Backup, StepResult};
    let mut out = Connection::open(dest)?;
    let backup = Backup::new(src, &mut out)?;
    for _ in 0..BACKUP_BUSY_RETRIES {
        match backup.step(-1)? {
            StepResult::Done => return Ok(()),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    Err(Error::Internal(
        "backup gave up: the database stayed locked".into(),
    ))
}

// A partial backup must not be mistaken for a good one, nor block a retry to the same path.
fn remove_on_error(result: Result<(), Error>, dest: &Path) -> Result<(), Error> {
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn run_tx<T>(
    conn: &mut Connection,
    actor: String,
    f: impl FnOnce(&mut Tx) -> Result<T, Error>,
) -> Result<T, Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut tx = Tx {
        tx,
        actor,
        tx_id: None,
    };
    let out = f(&mut tx)?;
    tx.tx.commit()?;
    Ok(out)
}

/// An open write transaction. Every mutation of shared data appends events through [`Tx::event`].
pub struct Tx<'c> {
    tx: Transaction<'c>,
    actor: String,
    tx_id: Option<i64>,
}

impl<'c> Tx<'c> {
    /// The underlying transaction, for `core::store` functions (and tests).
    pub fn conn(&self) -> &Transaction<'c> {
        &self.tx
    }

    /// The actor string (`me`, `agent:<name>`, `github`) recorded on events.
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// Appends one event. All events of one transaction share the first event's id as `tx_id`.
    pub fn event(
        &mut self,
        entity_type: &str,
        entity_id: i64,
        action: &str,
        diff: Option<&Diff>,
        note: Option<&str>,
    ) -> Result<i64, Error> {
        let e = events::NewEvent {
            entity_type,
            entity_id,
            action,
            actor: &self.actor,
            diff: diff.map(Diff::to_json),
            note,
        };
        let id = events::insert(&self.tx, &e, self.tx_id)?;
        self.tx_id.get_or_insert(id);
        Ok(id)
    }
}

fn create_private_file(path: &Path) -> Result<(), Error> {
    if let Some(dir) = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty() && !d.exists())
    {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    // Create the file ourselves so it is 0600 from the start; SQLite gives -wal/-shm the same mode.
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn configure(conn: &Connection) -> Result<(), Error> {
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(())
}

fn open_reader(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure(&conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_backup_removes_partial_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let dest = dir.path().join("partial.db");
        std::fs::write(&dest, b"half").unwrap();
        let r: Result<(), Error> = remove_on_error(Err(Error::Internal("disk full".into())), &dest);
        assert!(r.is_err());
        assert!(!dest.exists());
        std::fs::write(&dest, b"ok").unwrap();
        remove_on_error(Ok(()), &dest).unwrap();
        assert!(dest.exists());
    }
}
