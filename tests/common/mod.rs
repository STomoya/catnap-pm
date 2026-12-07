#![allow(dead_code)]

use std::path::{Path, PathBuf};

use catnap::core::store::{OpenOpts, Store};
use tempfile::TempDir;

pub fn opts() -> OpenOpts {
    OpenOpts {
        first_run_timezone: "system".into(),
    }
}

pub fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("catnap.db")
}

pub fn store() -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(&db_path(&dir), opts()).unwrap();
    (dir, store)
}

// Direct connection for assertions; tests may read the file but production SQL stays in core::store.
pub fn raw(path: &Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

pub fn me() -> catnap::core::Ctx {
    catnap::core::Ctx {
        user_id: 1,
        actor: catnap::core::Actor::Me,
    }
}
