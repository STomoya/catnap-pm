mod common;

use catnap::core::filters::{delete_filter, list_filters, save_filter};
use catnap::core::task_list::TaskFilter;
use catnap::core::types::Status;
use catnap::core::{Actor, Ctx, Error};
use serde_json::json;

fn user(id: i64) -> Ctx {
    Ctx {
        user_id: id,
        actor: Actor::Me,
    }
}

fn todo_mcp() -> TaskFilter {
    TaskFilter {
        status: Some(vec![Status::Todo]),
        labels: Some(vec!["mcp".into()]),
        ..TaskFilter::default()
    }
}

#[tokio::test]
async fn save_and_list() {
    let (_d, s) = common::store();
    save_filter(&s, &common::me(), " mcp todo ", &todo_mcp())
        .await
        .unwrap();
    let all = list_filters(&s, 1).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, "mcp todo");
    assert_eq!(all[0].1.status, Some(vec![Status::Todo]));
    assert_eq!(all[0].1.labels, Some(vec!["mcp".to_string()]));
}

#[tokio::test]
async fn save_overwrites_same_name() {
    let (_d, s) = common::store();
    save_filter(&s, &common::me(), "f", &todo_mcp())
        .await
        .unwrap();
    let f = TaskFilter {
        priority_max: Some(1),
        ..TaskFilter::default()
    };
    save_filter(&s, &common::me(), "f", &f).await.unwrap();
    let all = list_filters(&s, 1).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].1.priority_max, Some(1));
    assert_eq!(all[0].1.status, None);
}

#[tokio::test]
async fn bad_names_rejected() {
    let (_d, s) = common::store();
    for name in ["", "   ", "two\nlines", &"x".repeat(61)] {
        let e = save_filter(&s, &common::me(), name, &todo_mcp())
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Validation(_)), "{name:?}: {e:?}");
    }
}

#[tokio::test]
async fn nested_saved_filter_rejected() {
    let (_d, s) = common::store();
    let f = TaskFilter {
        saved_filter: Some("other".into()),
        ..TaskFilter::default()
    };
    let e = save_filter(&s, &common::me(), "nested", &f)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn delete_missing_is_not_found() {
    let (_d, s) = common::store();
    let e = delete_filter(&s, &common::me(), "nope").await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "{e:?}");
    save_filter(&s, &common::me(), "f", &todo_mcp())
        .await
        .unwrap();
    delete_filter(&s, &common::me(), "f").await.unwrap();
    assert!(list_filters(&s, 1).await.unwrap().is_empty());
}

#[tokio::test]
async fn filters_are_per_user() {
    let (d, s) = common::store();
    common::raw(&common::db_path(&d))
        .execute("INSERT INTO users (id, username) VALUES (2, 'other')", [])
        .unwrap();
    save_filter(&s, &user(2), "theirs", &todo_mcp())
        .await
        .unwrap();
    assert!(list_filters(&s, 1).await.unwrap().is_empty());
    assert_eq!(list_filters(&s, 2).await.unwrap().len(), 1);
    let e = delete_filter(&s, &common::me(), "theirs")
        .await
        .unwrap_err();
    assert!(matches!(e, Error::NotFound(_)));
}

#[tokio::test]
async fn saving_writes_no_event() {
    let (d, s) = common::store();
    save_filter(&s, &common::me(), "f", &todo_mcp())
        .await
        .unwrap();
    let n: i64 = common::raw(&common::db_path(&d))
        .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn list_task_uses_saved_filter() {
    use common::mcp::*;
    let (_d, s, r, t) = app().await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    for (title, labels) in [("tagged", json!(["mcp"])), ("plain", json!([]))] {
        let (_, v) = call(
            &r,
            &t,
            "create_task",
            json!({"project":"CAT","title":title,"labels":labels}),
        )
        .await;
        tool_ok(&v);
    }
    save_filter(&s, &common::me(), "mcp todo", &todo_mcp())
        .await
        .unwrap();
    let (_, v) = call(
        &r,
        &t,
        "list_tasks",
        json!({"filter": {"saved_filter": "mcp todo"}}),
    )
    .await;
    let out = tool_ok(&v);
    let titles: Vec<&str> = out["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["tagged"]);
}
