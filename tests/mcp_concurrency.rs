mod common;

use std::collections::HashSet;

use catnap::core::tasks::{TaskPatch, update_task};
use common::mcp::*;
use common::{key, me};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_mcp_writers_no_busy() {
    let (_d, s, r, t) = app_with(|c| {
        c.limits.calls_per_minute = 0;
        c.limits.writes_per_minute = 0;
        c.limits.identical_call_limit = 0;
    })
    .await;
    let (_, v) = call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"})).await;
    tool_ok(&v);
    let (_, v) = call(
        &r,
        &t,
        "create_task",
        json!({"project":"CAT","title":"target"}),
    )
    .await;
    tool_ok(&v);

    let mut handles = Vec::new();
    for i in 0..40 {
        let (r, t) = (r.clone(), t.clone());
        handles.push(tokio::spawn(async move {
            let (tool, args) = if i % 2 == 0 {
                (
                    "create_task",
                    json!({"project":"CAT","title":format!("t{i}")}),
                )
            } else {
                (
                    "write_document",
                    json!({"project":"CAT","path":format!("d{i}.md"),"content":"x"}),
                )
            };
            let (_, v) = call(&r, &t, tool, args).await;
            tool_ok(&v)
        }));
    }
    for i in 0..10 {
        let s = s.clone();
        handles.push(tokio::spawn(async move {
            let patch = TaskPatch {
                body: Some(format!("edit {i}")),
                ..Default::default()
            };
            let task = update_task(&s, &me(), &key("CAT-1"), patch).await.unwrap();
            json!({"key": task.task.key})
        }));
    }
    let mut task_keys = HashSet::new();
    for h in handles {
        let v = h.await.unwrap();
        if let Some(k) = v["key"].as_str().filter(|k| *k != "CAT-1") {
            assert!(task_keys.insert(k.to_string()), "duplicate key {k}");
        }
    }
    assert_eq!(task_keys.len(), 20);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn browser_and_mcp_writers_no_busy() {
    use axum::http::StatusCode;
    use common::web;
    let a = web::app_with(|c| {
        c.limits.calls_per_minute = 0;
        c.limits.writes_per_minute = 0;
        c.limits.identical_call_limit = 0;
    })
    .await;
    let au = std::sync::Arc::new(web::login(&a).await);
    let t = token(&a.store, "test", catnap::core::auth::Scope::Write).await;
    let r = a.router.clone();
    tool_ok(
        &call(&r, &t, "create_project", json!({"key":"CAT","name":"Cat"}))
            .await
            .1,
    );
    for title in ["edit me", "move me"] {
        tool_ok(
            &call(
                &r,
                &t,
                "create_task",
                json!({"project":"CAT","title":title}),
            )
            .await
            .1,
        );
    }
    let res = web::send_json(
        &a,
        "POST",
        "/ui/notes",
        &json!({"title":"N","body":"x"}),
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let note: serde_json::Value = serde_json::from_str(&web::body(res).await).unwrap();
    let note_path = std::sync::Arc::new(format!("/ui/notes/{}", note["id"]));
    let a = std::sync::Arc::new(a);

    let mut handles = Vec::new();
    for i in 0..20 {
        let (r, t) = (r.clone(), t.clone());
        handles.push(tokio::spawn(async move {
            let (s, v) = call(
                &r,
                &t,
                "create_task",
                json!({"project":"CAT","title":format!("m{i}")}),
            )
            .await;
            tool_ok(&v);
            s
        }));
    }
    for i in 0..8 {
        let (a, au, note_path) = (a.clone(), au.clone(), note_path.clone());
        handles.push(tokio::spawn(async move {
            let text = format!("ui {i}");
            let res = match i % 4 {
                0 => {
                    web::send_form(
                        &a,
                        "PATCH",
                        "/ui/tasks/CAT-1",
                        &[("revision", "1"), ("title", &text)],
                        &au,
                    )
                    .await
                }
                1 => {
                    web::post_form(
                        &a,
                        "/ui/tasks/CAT-2/move",
                        &[("revision", "1"), ("status", "doing")],
                        &au,
                    )
                    .await
                }
                2 => {
                    web::send_json(
                        &a,
                        "PUT",
                        &note_path,
                        &json!({"title":"N","body":text,"expected_revision":1}),
                        &au,
                    )
                    .await
                }
                _ => web::send_json(&a, "PUT", "/ui/clipboard", &json!({"body": text}), &au).await,
            };
            res.status()
        }));
    }
    for h in handles {
        let s = h.await.unwrap();
        assert!(
            s.is_success() || s == StatusCode::CONFLICT,
            "unexpected status {s}"
        );
    }
}
