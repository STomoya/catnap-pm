mod common;

use catnap::core::store::Store;
use catnap::core::tasks::{self, Sort, TaskPatch, TaskQuery, update_task};
use catnap::core::types::Status;
use common::{db_path, key, me, new_task, project, raw, store};
use serde_json::{Value, json};
use tempfile::TempDir;

fn query(filter: Value, sort: Sort, limit: u32, cursor: Option<String>) -> TaskQuery {
    TaskQuery {
        filter: serde_json::from_value(filter).unwrap(),
        sort,
        limit,
        cursor,
    }
}

async fn keys(s: &Store, filter: Value) -> Vec<String> {
    let page = tasks::list_tasks(s, &me(), query(filter, Sort::Priority, 200, None))
        .await
        .unwrap();
    let mut k: Vec<String> = page.tasks.into_iter().map(|t| t.key).collect();
    k.sort();
    k
}

async fn mk(s: &Store, f: impl FnOnce(&mut tasks::NewTask)) -> String {
    let mut t = new_task("CAT", "task");
    f(&mut t);
    tasks::create_task(s, &me(), t).await.unwrap().key
}

async fn setup() -> (TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    raw(&db_path(&d))
        .execute("UPDATE users SET timezone = 'UTC'", [])
        .unwrap();
    (d, s)
}

fn v(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

fn today_utc() -> jiff::civil::Date {
    jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date()
}

#[tokio::test]
async fn default_status_excludes_backlog_done_cancelled() {
    let (_d, s) = setup().await;
    for st in [
        Status::Backlog,
        Status::Todo,
        Status::Doing,
        Status::Blocked,
        Status::Done,
        Status::Cancelled,
    ] {
        mk(&s, |t| t.status = Some(st)).await;
    }
    assert_eq!(keys(&s, json!({})).await, v(&["CAT-2", "CAT-3", "CAT-4"]));
    assert_eq!(
        keys(&s, json!({"status":["done","backlog"]})).await,
        v(&["CAT-1", "CAT-5"])
    );
}

#[tokio::test]
async fn each_field_filters() {
    let (d, s) = setup().await;
    project(&s, "DOG").await;
    let today = today_utc();
    let yesterday = today.yesterday().unwrap().to_string();
    let tomorrow = today.tomorrow().unwrap().to_string();
    mk(&s, |t| {
        t.priority = Some(0);
        t.labels = vec!["ui".into(), "bug".into()];
        t.due_date = Some(yesterday.clone());
        t.start_date = Some("2026-01-10".into());
    })
    .await; // CAT-1
    mk(&s, |t| {
        t.priority = Some(3);
        t.labels = vec!["ui".into()];
        t.parent = Some(key("CAT-1"));
        t.due_date = Some(tomorrow.clone());
    })
    .await; // CAT-2
    mk(&s, |t| t.due_date = Some(yesterday.clone())).await; // CAT-3, archived below
    let mut dog = new_task("DOG", "other");
    dog.priority = Some(1);
    tasks::create_task(&s, &me(), dog).await.unwrap(); // DOG-1
    update_task(
        &s,
        &me(),
        &key("CAT-3"),
        TaskPatch {
            archived: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id) SELECT id, 'issue', 'o/r', '1' FROM task_view WHERE key = 'CAT-2'",
            [],
        )
        .unwrap();

    assert_eq!(keys(&s, json!({"project":"DOG"})).await, v(&["DOG-1"]));
    assert_eq!(
        keys(&s, json!({"priority_max":1})).await,
        v(&["CAT-1", "DOG-1"])
    );
    assert_eq!(
        keys(&s, json!({"labels":["UI"]})).await,
        v(&["CAT-1", "CAT-2"])
    );
    assert_eq!(
        keys(&s, json!({"labels":["ui","bug"]})).await,
        v(&["CAT-1"])
    );
    assert_eq!(keys(&s, json!({"parent":"CAT-1"})).await, v(&["CAT-2"]));
    assert_eq!(
        keys(&s, json!({"parent":null})).await,
        v(&["CAT-1", "DOG-1"])
    );
    assert_eq!(
        keys(&s, json!({"due_before": tomorrow})).await,
        v(&["CAT-1"])
    );
    assert_eq!(
        keys(&s, json!({"due_after": yesterday})).await,
        v(&["CAT-2"])
    );
    assert_eq!(
        keys(&s, json!({"start_before":"2026-01-10"})).await,
        Vec::<String>::new()
    );
    assert_eq!(
        keys(&s, json!({"start_after":"2026-01-09"})).await,
        v(&["CAT-1"])
    );
    assert_eq!(keys(&s, json!({"overdue":true})).await, v(&["CAT-1"]));
    assert_eq!(
        keys(&s, json!({"overdue":false})).await,
        v(&["CAT-2", "DOG-1"])
    );
    assert_eq!(
        keys(&s, json!({"has_github_link":true})).await,
        v(&["CAT-2"])
    );
    assert_eq!(
        keys(&s, json!({"has_github_link":false})).await,
        v(&["CAT-1", "DOG-1"])
    );
    assert_eq!(
        keys(&s, json!({"include_archived":true,"project":"CAT"})).await,
        v(&["CAT-1", "CAT-2", "CAT-3"])
    );
}

fn dep(d: &TempDir, task: &str, on: &str, kind: &str) {
    raw(&db_path(d))
        .execute(
            "INSERT OR REPLACE INTO dependencies (task_id, depends_on_id, type)
             SELECT a.id, b.id, ?3 FROM task_view a, task_view b WHERE a.key = ?1 AND b.key = ?2",
            rusqlite::params![task, on, kind],
        )
        .unwrap();
}

fn set_status(d: &TempDir, task: &str, status: &str) {
    raw(&db_path(d))
        .execute(
            "UPDATE tasks SET status = ?2 WHERE id = (SELECT id FROM task_view WHERE key = ?1)",
            rusqlite::params![task, status],
        )
        .unwrap();
}

#[tokio::test]
async fn ready_and_blocked_by_deps() {
    let (d, s) = setup().await;
    for _ in 0..4 {
        mk(&s, |_| {}).await;
    }
    dep(&d, "CAT-2", "CAT-1", "finish_to_start");
    assert!(
        !keys(&s, json!({"ready":true}))
            .await
            .contains(&"CAT-2".to_string())
    );
    assert_eq!(
        keys(&s, json!({"blocked_by_deps":true})).await,
        v(&["CAT-2"])
    );
    set_status(&d, "CAT-1", "done");
    assert!(
        keys(&s, json!({"ready":true}))
            .await
            .contains(&"CAT-2".to_string())
    );
    assert!(keys(&s, json!({"blocked_by_deps":true})).await.is_empty());

    dep(&d, "CAT-3", "CAT-4", "start_to_start");
    assert_eq!(
        keys(&s, json!({"blocked_by_deps":true})).await,
        v(&["CAT-3"])
    );
    set_status(&d, "CAT-4", "doing");
    assert!(
        keys(&s, json!({"ready":true}))
            .await
            .contains(&"CAT-3".to_string())
    );

    set_status(&d, "CAT-4", "todo");
    dep(&d, "CAT-3", "CAT-4", "finish_to_finish");
    assert!(
        keys(&s, json!({"ready":true}))
            .await
            .contains(&"CAT-3".to_string())
    );
    // CAT-1 is done (outside the default statuses) and CAT-2..4 are all ready now.
    assert!(keys(&s, json!({"ready":false})).await.is_empty());
}

#[tokio::test]
async fn text_matches_title_body_comment() {
    let (_d, s) = setup().await;
    mk(&s, |t| t.title = "Parser rewrite".into()).await;
    mk(&s, |t| t.body = Some("the tokenizer is slow".into())).await;
    let k = mk(&s, |_| {}).await;
    tasks::add_comment(&s, &me(), &key(&k), "seen a crash in production".into())
        .await
        .unwrap();
    mk(&s, |_| {}).await;
    assert_eq!(keys(&s, json!({"text":"parser"})).await, v(&["CAT-1"]));
    assert_eq!(keys(&s, json!({"text":"tokenizer"})).await, v(&["CAT-2"]));
    assert_eq!(keys(&s, json!({"text":"crash"})).await, v(&["CAT-3"]));
}

#[tokio::test]
async fn hostile_fts_text() {
    let (_d, s) = setup().await;
    mk(&s, |t| t.title = "near the end".into()).await;
    for q in [
        "\"",
        "*",
        "NEAR(",
        "a OR",
        "((",
        "title:x",
        "\"unterminated",
    ] {
        let r = tasks::list_tasks(
            &s,
            &me(),
            query(json!({"text": q}), Sort::Priority, 50, None),
        )
        .await;
        assert!(r.is_ok(), "{q}: {r:?}");
    }
    for bad in ["(\u{0}", "a\u{0}b", "", "   "] {
        let e = tasks::list_tasks(
            &s,
            &me(),
            query(json!({"text": bad}), Sort::Priority, 50, None),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code(), "validation", "{bad:?}");
    }
    let long = "a".repeat(501);
    let e = tasks::list_tasks(
        &s,
        &me(),
        query(json!({"text": long}), Sort::Priority, 50, None),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code(), "validation");
}

#[tokio::test]
async fn pagination_every_sort() {
    let (_d, s) = setup().await;
    let dues = [
        Some("2026-03-01"),
        None,
        Some("2026-01-01"),
        Some("2026-03-01"),
        None,
        Some("2026-02-01"),
        Some("2026-01-15"),
    ];
    for (i, due) in dues.iter().enumerate() {
        let p = (i % 3) as u8;
        mk(&s, |t| {
            t.priority = Some(p);
            t.due_date = due.map(str::to_string);
            t.start_date = due.map(str::to_string);
        })
        .await;
    }
    for sort in [
        Sort::Priority,
        Sort::DueDate,
        Sort::StartDate,
        Sort::UpdatedAt,
        Sort::CreatedAt,
        Sort::Manual,
    ] {
        let all = tasks::list_tasks(&s, &me(), query(json!({}), sort, 200, None))
            .await
            .unwrap();
        assert_eq!(all.tasks.len(), 7);
        assert!(all.next_cursor.is_none());
        let mut paged = Vec::new();
        let mut cursor = None;
        loop {
            let page = tasks::list_tasks(&s, &me(), query(json!({}), sort, 3, cursor))
                .await
                .unwrap();
            assert!(page.tasks.len() <= 3);
            paged.extend(page.tasks.into_iter().map(|t| t.key));
            match page.next_cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        let want: Vec<String> = all.tasks.into_iter().map(|t| t.key).collect();
        assert_eq!(paged, want, "{sort:?}");
        if sort == Sort::DueDate {
            assert_eq!(
                &want[5..],
                &["CAT-2".to_string(), "CAT-5".to_string()],
                "no date last"
            );
            assert_eq!(want[0], "CAT-3");
        }
    }
}

#[tokio::test]
async fn tampered_cursor_is_validation() {
    let (_d, s) = setup().await;
    for _ in 0..3 {
        mk(&s, |_| {}).await;
    }
    for bad in ["garbage!!", "eyJ4IjoxfQ", ""] {
        let e = tasks::list_tasks(
            &s,
            &me(),
            query(json!({}), Sort::Priority, 1, Some(bad.into())),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code(), "validation", "{bad}");
    }
    let page = tasks::list_tasks(&s, &me(), query(json!({}), Sort::Priority, 1, None))
        .await
        .unwrap();
    let e = tasks::list_tasks(
        &s,
        &me(),
        query(json!({}), Sort::DueDate, 1, page.next_cursor),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code(), "validation");
}

#[tokio::test]
async fn saved_filter_refined_and_nested_rejected() {
    let (d, s) = setup().await;
    mk(&s, |t| t.priority = Some(0)).await;
    mk(&s, |t| {
        t.priority = Some(0);
        t.labels = vec!["ui".into()];
    })
    .await;
    mk(&s, |t| t.priority = Some(4)).await;
    let c = raw(&db_path(&d));
    c.execute("INSERT INTO saved_filters (user_id, name, query) VALUES (1, 'urgent', '{\"priority_max\":0}')", []).unwrap();
    c.execute("INSERT INTO saved_filters (user_id, name, query) VALUES (1, 'nested', '{\"saved_filter\":\"urgent\"}')", []).unwrap();
    assert_eq!(
        keys(&s, json!({"saved_filter":"urgent"})).await,
        v(&["CAT-1", "CAT-2"])
    );
    assert_eq!(
        keys(&s, json!({"saved_filter":"urgent","labels":["ui"]})).await,
        v(&["CAT-2"])
    );
    assert_eq!(
        keys(&s, json!({"saved_filter":"urgent","priority_max":4})).await,
        v(&["CAT-1", "CAT-2", "CAT-3"])
    );
    let e = tasks::list_tasks(
        &s,
        &me(),
        query(json!({"saved_filter":"nested"}), Sort::Priority, 50, None),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code(), "validation");
    let e = tasks::list_tasks(
        &s,
        &me(),
        query(json!({"saved_filter":"nope"}), Sort::Priority, 50, None),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code(), "not_found");
}

#[tokio::test]
async fn list_rows_carry_revision_and_progress() {
    let (_d, s) = setup().await;
    mk(&s, |_| {}).await;
    mk(&s, |t| t.parent = Some(key("CAT-1"))).await;
    let page = tasks::list_tasks(
        &s,
        &me(),
        query(json!({"parent":null}), Sort::Priority, 50, None),
    )
    .await
    .unwrap();
    let row = serde_json::to_value(&page.tasks[0]).unwrap();
    assert_eq!(row["revision"], 1);
    assert_eq!(row["subtask_progress"], json!({"done":0,"total":1}));
}

#[tokio::test]
async fn list_rows_flag_milestones() {
    let (_d, s) = setup().await;
    mk(&s, |t| t.is_milestone = Some(true)).await;
    mk(&s, |_| {}).await;
    let page = tasks::list_tasks(&s, &me(), query(json!({}), Sort::Priority, 50, None))
        .await
        .unwrap();
    let flag = |k: &str| {
        let t = page.tasks.iter().find(|t| t.key == k).unwrap();
        serde_json::to_value(t).unwrap()["is_milestone"].clone()
    };
    assert_eq!((flag("CAT-1"), flag("CAT-2")), (json!(true), json!(false)));
}
