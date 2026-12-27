mod common;

use std::os::unix::fs::PermissionsExt;

use catnap::core::store::{OpenOpts, Store};
use common::{db_path, opts, raw, store};
use tempfile::TempDir;

fn mode(p: &std::path::Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn fresh_db_is_latest_with_seed() {
    let (dir, _s) = store();
    let c = raw(&db_path(&dir));
    let v: i64 = c
        .query_row("SELECT max(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(v, 2);
    let (name, role): (String, String) = c
        .query_row("SELECT username, role FROM users", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((name.as_str(), role.as_str()), ("me", "admin"));
    let title: String = c
        .query_row(
            "SELECT title FROM notes WHERE kind = 'clipboard'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(title, "Clipboard");
}

#[test]
fn fts5_available() {
    let (dir, _s) = store();
    let n: i64 = raw(&db_path(&dir))
        .query_row("SELECT count(*) FROM tasks_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn wal_mode_is_persistent() {
    let (dir, _s) = store();
    let mode: String = raw(&db_path(&dir))
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn reopen_is_noop() {
    let (dir, s) = store();
    drop(s);
    let _s = Store::open(&db_path(&dir), opts()).unwrap();
    let c = raw(&db_path(&dir));
    let users: i64 = c
        .query_row("SELECT count(*) FROM users", [], |r| r.get(0))
        .unwrap();
    let migs: i64 = c
        .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!((users, migs), (1, 2));
}

#[test]
fn v1_links_survive_upgrade_and_sha256_is_accepted() {
    let dir = TempDir::new().unwrap();
    let sha1 = "a".repeat(40);
    let c = raw(&db_path(&dir));
    c.execute_batch(include_str!("../migrations/0001_init.sql"))
        .unwrap();
    c.execute_batch(&format!(
        "INSERT INTO projects (id, key, name) VALUES (1, 'CAT', 'Cat');
         INSERT INTO tasks (id, project_id, seq, title) VALUES (1, 1, 1, 't');
         INSERT INTO links (id, task_id, kind, repo, external_id, url, external_title, external_state, etag, synced_at, source, dismissed_at)
           VALUES (3, 1, 'pr', 'o/r', '5', 'u', 'T', 'open', 'e', 's', 'branch', 'd');
         INSERT INTO links (id, task_id, kind, repo, external_id) VALUES (7, 1, 'commit', 'o/r', '{sha1}');
         INSERT INTO links (id, task_id, kind, external_id) VALUES (9, 1, 'url', 'https://example.com');"
    ))
    .unwrap();
    let dump = |c: &rusqlite::Connection| -> Vec<Vec<rusqlite::types::Value>> {
        c.prepare(
            "SELECT id, task_id, provider, kind, repo, external_id, url, external_title,
                    external_state, etag, synced_at, source, dismissed_at FROM links ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| (0..13).map(|i| r.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    let before = dump(&c);
    assert_eq!(before.len(), 3);
    drop(c);

    let _s = Store::open(&db_path(&dir), opts()).unwrap();
    let c = raw(&db_path(&dir));
    assert_eq!(dump(&c), before);
    let add = |id: &str| {
        c.execute(
            "INSERT INTO links (task_id, kind, repo, external_id) VALUES (1, 'commit', 'o/r', ?1)",
            [id],
        )
    };
    add(&"b".repeat(64)).unwrap();
    for bad in ["b".repeat(41), "b".repeat(63), "B".repeat(64)] {
        assert!(add(&bad).is_err(), "{bad}");
    }
    assert!(add(&sha1).is_err(), "the unique index is kept");
    c.execute("DELETE FROM tasks WHERE id = 1", []).unwrap();
    assert!(dump(&c).is_empty(), "links still cascade with their task");
}

#[test]
fn newer_db_refused() {
    let (dir, s) = store();
    drop(s);
    raw(&db_path(&dir))
        .execute("INSERT INTO schema_migrations(version) VALUES (99)", [])
        .unwrap();
    let err = Store::open(&db_path(&dir), opts())
        .err()
        .expect("newer db must be refused");
    assert!(err.to_string().contains("newer"), "{err}");
}

#[test]
fn first_run_timezone_applied_once() {
    let dir = TempDir::new().unwrap();
    let tz = |s: &str| OpenOpts {
        first_run_timezone: s.into(),
    };
    drop(Store::open(&db_path(&dir), tz("Asia/Tokyo")).unwrap());
    drop(Store::open(&db_path(&dir), tz("UTC")).unwrap());
    let got: String = raw(&db_path(&dir))
        .query_row("SELECT timezone FROM users WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(got, "Asia/Tokyo");
}

#[test]
fn permissions() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("sub");
    let db = data.join("catnap.db");
    let _s = Store::open(&db, opts()).unwrap();
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&db), 0o600);
    raw(&db)
        .execute("INSERT INTO labels(name) VALUES ('x')", [])
        .unwrap();
    assert_eq!(mode(&data.join("catnap.db-wal")), 0o600);
}

#[test]
fn two_fresh_opens_race_safely() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let db = db.clone();
            std::thread::spawn(move || Store::open(&db, opts()).map(|_| ()))
        })
        .collect();
    for h in handles {
        h.join().unwrap().unwrap();
    }
}
