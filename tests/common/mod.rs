#![allow(dead_code)]

pub mod gh_mock;
pub mod mcp;
pub mod web;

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

pub async fn project(s: &Store, key: &str) {
    catnap::core::projects::create_project(
        s,
        &me(),
        catnap::core::projects::NewProject {
            key: key.into(),
            name: key.into(),
            description: None,
            default_repo: None,
        },
    )
    .await
    .unwrap();
}

pub fn new_task(project: &str, title: &str) -> catnap::core::tasks::NewTask {
    catnap::core::tasks::NewTask::new(
        catnap::core::types::ProjectKey::parse(project).unwrap(),
        title,
    )
}

pub fn key(s: &str) -> catnap::core::types::TaskKey {
    catnap::core::types::TaskKey::parse(s).unwrap()
}
