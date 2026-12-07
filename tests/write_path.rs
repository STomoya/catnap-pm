mod common;

use catnap::core::events::Diff;
use catnap::core::store::Store;
use catnap::core::{Actor, Ctx, Error};
use common::{db_path, me, opts, raw, store};

fn events(path: &std::path::Path) -> Vec<(i64, Option<i64>, String)> {
    let c = raw(path);
    let mut st = c
        .prepare("SELECT id, tx_id, actor FROM events ORDER BY id")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn events_share_tx_id() {
    let (dir, s) = store();
    s.write(&me(), |tx| {
        for i in 1..=3 {
            tx.event("task", i, "update", None, None)?;
        }
        Ok(())
    })
    .await
    .unwrap();
    let ev = events(&db_path(&dir));
    assert_eq!(ev.len(), 3);
    assert!(ev.iter().all(|e| e.1 == Some(ev[0].0)));
}

#[tokio::test]
async fn separate_writes_get_separate_tx_ids() {
    let (dir, s) = store();
    for _ in 0..2 {
        s.write(&me(), |tx| {
            tx.event("task", 1, "update", None, None).map(|_| ())
        })
        .await
        .unwrap();
    }
    let ev = events(&db_path(&dir));
    assert_eq!(ev[0].1, Some(ev[0].0));
    assert_eq!(ev[1].1, Some(ev[1].0));
}

#[tokio::test]
async fn error_rolls_back_events() {
    let (dir, s) = store();
    let r: Result<(), Error> = s
        .write(&me(), |tx| {
            tx.event("task", 1, "update", None, None)?;
            Err(Error::Validation("nope".into()))
        })
        .await;
    assert!(matches!(r, Err(Error::Validation(_))));
    assert!(events(&db_path(&dir)).is_empty());
}

#[tokio::test]
async fn actor_recorded() {
    let (dir, s) = store();
    let ctx = Ctx {
        user_id: 1,
        actor: Actor::Agent("bot".into()),
    };
    s.write(&ctx, |tx| {
        tx.event("task", 1, "update", None, None).map(|_| ())
    })
    .await
    .unwrap();
    assert_eq!(events(&db_path(&dir))[0].2, "agent:bot");
}

#[tokio::test]
async fn diff_and_note_stored() {
    let (dir, s) = store();
    s.write(&me(), |tx| {
        let mut d = Diff::default();
        d.field("title", &"a", &"b");
        tx.event("task", 1, "update", Some(&d), Some("why"))
            .map(|_| ())
    })
    .await
    .unwrap();
    let (diff, note): (String, String) = raw(&db_path(&dir))
        .query_row("SELECT diff, note FROM events", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(diff, r#"{"title":{"new":"b","old":"a"}}"#);
    assert_eq!(note, "why");
}

#[tokio::test]
async fn read_sees_committed_writes() {
    let (_dir, s) = store();
    s.write(&me(), |tx| {
        tx.event("task", 7, "update", None, None).map(|_| ())
    })
    .await
    .unwrap();
    let n: i64 = s
        .read(|c| Ok(c.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn diff_skips_unchanged() {
    let mut d = Diff::default();
    d.field("a", &1, &1);
    d.field("b", &1, &2);
    assert_eq!(d.to_json(), r#"{"b":{"new":2,"old":1}}"#);
    let mut e = Diff::default();
    e.added_removed("labels", vec![], vec![]);
    assert!(e.is_empty());
    e.added_removed("labels", vec!["x".into()], vec![]);
    assert_eq!(e.to_json(), r#"{"labels":{"added":["x"],"removed":[]}}"#);
}

#[test]
fn error_codes() {
    let cases = [
        (Error::NotFound(String::new()), "not_found"),
        (Error::Validation(String::new()), "validation"),
        (
            Error::Conflict {
                message: String::new(),
                current_revision: 1,
                current: serde_json::Value::Null,
            },
            "conflict",
        ),
        (Error::IdempotencyKeyReused, "idempotency_key_reused"),
        (Error::Cycle(String::new()), "cycle"),
        (Error::Forbidden, "forbidden"),
        (
            Error::RateLimited {
                retry_after_seconds: 1,
            },
            "rate_limited",
        ),
        (Error::LoopDetected, "loop_detected"),
        (Error::RepeatedErrors, "repeated_errors"),
        (
            Error::SecretSuspected { patterns: vec![] },
            "secret_suspected",
        ),
        (Error::Internal(String::new()), "internal"),
    ];
    for (e, code) in cases {
        assert_eq!(e.code(), code);
    }
    assert_eq!(
        Error::RepeatedErrors.to_string(),
        "The same error has occurred repeatedly. Stop retrying this call and report the problem to the user."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_writers_two_processes_no_busy() {
    let (dir, a) = store();
    let b = Store::open(&db_path(&dir), opts()).unwrap();
    let mut handles = Vec::new();
    for i in 0..8 {
        let s = if i % 2 == 0 { a.clone() } else { b.clone() };
        handles.push(tokio::spawn(async move {
            for j in 0..50 {
                s.write(&me(), move |tx| {
                    let n: i64 = tx
                        .conn()
                        .query_row("SELECT count(*) FROM labels", [], |r| r.get(0))?;
                    tx.conn().execute(
                        "INSERT INTO labels(name) VALUES (?1)",
                        [format!("l-{i}-{j}-{n}")],
                    )?;
                    Ok(())
                })
                .await?;
            }
            Ok::<_, Error>(())
        }));
    }
    for h in handles {
        h.await.unwrap().unwrap();
    }
    let n: i64 = raw(&db_path(&dir))
        .query_row("SELECT count(*) FROM labels", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 400);
}

#[tokio::test(flavor = "current_thread")]
async fn drop_does_not_wait_for_queued_writes() {
    let (_dir, s) = store();
    let ctx = me();
    let slow = s.write(&ctx, |_tx| {
        std::thread::sleep(std::time::Duration::from_millis(400));
        Ok(())
    });
    // The job is queued on the writer; the caller gives up on it.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(20), slow).await;
    let started = std::time::Instant::now();
    drop(s);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(200),
        "drop blocked the runtime"
    );
}

#[tokio::test]
async fn open_async_runs_migrations() {
    let dir = tempfile::TempDir::new().unwrap();
    let s = Store::open_async(db_path(&dir), opts()).await.unwrap();
    let n: i64 = s
        .read(|c| Ok(c.query_row("SELECT count(*) FROM users", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(n, 1);
}
