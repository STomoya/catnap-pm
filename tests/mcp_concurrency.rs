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
