mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

use catnap::cli::{healthcheck, seed};
use catnap::web;
use common::{db_path, raw, store};

async fn spawn_server() -> (tempfile::TempDir, SocketAddr) {
    let (d, s) = store();
    let app = web::router(s, &common::mcp::config(&d, &[])).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (d, addr)
}

fn get(addr: SocketAddr, path: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthz_ok() {
    let (_d, addr) = spawn_server().await;
    let resp = tokio::task::spawn_blocking(move || get(addr, "/healthz"))
        .await
        .unwrap();
    assert!(
        resp.starts_with("HTTP/1.0 200") || resp.starts_with("HTTP/1.1 200"),
        "{resp}"
    );
    assert!(
        resp.to_ascii_lowercase()
            .contains("content-type: text/plain"),
        "{resp}"
    );
    assert!(resp.ends_with("\r\n\r\nok"), "{resp}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_probe() {
    let (_d, addr) = spawn_server().await;
    assert!(
        tokio::task::spawn_blocking(move || healthcheck::probe(addr, "localhost"))
            .await
            .unwrap()
    );
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    assert!(
        !tokio::task::spawn_blocking(move || healthcheck::probe(closed, "localhost"))
            .await
            .unwrap()
    );
}

#[test]
fn healthcheck_target_address() {
    let t = |b: &str| healthcheck::target(b.parse().unwrap()).to_string();
    assert_eq!(t("0.0.0.0:8787"), "127.0.0.1:8787");
    assert_eq!(t("[::]:8787"), "[::1]:8787");
    assert_eq!(t("10.8.0.2:9000"), "10.8.0.2:9000");
}

#[tokio::test]
async fn seed_is_deterministic() {
    let dump = |d: &tempfile::TempDir| -> Vec<(String, String, Option<String>, Option<i64>)> {
        let c = raw(&db_path(d));
        let mut st = c
            .prepare("SELECT title, body, start_date, parent_id FROM tasks ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let (d1, s1) = store();
    let (d2, s2) = store();
    seed::seed(&s1, 50).await.unwrap();
    seed::seed(&s2, 50).await.unwrap();
    let (a, b) = (dump(&d1), dump(&d2));
    assert_eq!(a.len(), 50);
    assert_eq!(a, b);
    assert!(
        a.iter().any(|r| r.3.is_some()),
        "fixture should include subtasks"
    );
    let c = raw(&db_path(&d1));
    let count = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT count(*) FROM documents"), 200);
    assert_eq!(count("SELECT count(*) FROM document_versions"), 50);
    assert!(count("SELECT min(size) FROM documents") >= 2000);
    assert_eq!(count("SELECT count(*) FROM notes WHERE kind = 'note'"), 300);
    assert!(count("SELECT min(size) FROM notes WHERE kind = 'note'") >= 1024);
    assert_eq!(count("SELECT count(*) FROM note_tags"), 600);
    let notes = |d: &tempfile::TempDir| -> Vec<(String, String)> {
        let c = raw(&db_path(d));
        let mut st = c
            .prepare("SELECT title, body FROM notes ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(notes(&d1), notes(&d2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_with_custom_hosts() {
    let (d, s) = store();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = common::mcp::config(
        &d,
        &[
            ("CATNAP_BIND", addr.as_str()),
            ("CATNAP_ALLOWED_HOSTS", "catnap.test"),
        ],
    );
    let app = web::router(s, &cfg).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let result = tokio::task::spawn_blocking(move || healthcheck::run(&cfg))
        .await
        .unwrap();
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn seed_has_edges_and_schedule_runs() {
    let (d, s) = store();
    seed::seed(&s, 1200).await.unwrap();
    let edges: i64 = raw(&db_path(&d))
        .query_row("SELECT count(*) FROM dependencies", [], |r| r.get(0))
        .unwrap();
    assert_eq!(edges, 1000);
    let q = catnap::core::schedule::ScheduleQuery {
        project: None,
        horizon_days: 14,
    };
    let r = catnap::core::schedule::get_schedule(&s, &common::me(), q)
        .await
        .unwrap();
    assert!(!r.critical_path.is_empty());
}
