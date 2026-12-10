use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use catnap::cli::{healthcheck, tls};
use catnap::web;

mod common;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tls")
        .join(name)
}

async fn spawn_tls() -> (tempfile::TempDir, SocketAddr) {
    let (d, s) = common::store();
    let app = web::router(s, &common::mcp::config(&d, &[])).unwrap();
    let cfg = tls::server_config(&fixture("cert.pem"), &fixture("key.pem")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(tls::serve(listener, app, cfg, std::future::pending()));
    (d, addr)
}

async fn probe_tls(addr: SocketAddr) -> bool {
    tokio::task::spawn_blocking(move || healthcheck::probe_tls(addr, "localhost"))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_serves_healthz() {
    let (_d, addr) = spawn_tls().await;
    assert!(probe_tls(addr).await);
    let plain = tokio::task::spawn_blocking(move || healthcheck::probe(addr, "localhost"))
        .await
        .unwrap();
    assert!(!plain);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_http_does_not_stop_tls_listener() {
    let (_d, addr) = spawn_tls().await;
    tokio::task::spawn_blocking(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n");
    })
    .await
    .unwrap();
    assert!(probe_tls(addr).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_handshake_does_not_block() {
    let (_d, addr) = spawn_tls().await;
    let _idle = TcpStream::connect(addr).unwrap();
    let start = Instant::now();
    assert!(probe_tls(addr).await);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn bad_key_errors() {
    let cert = fixture("cert.pem");
    let e = tls::server_config(&cert, &cert).unwrap_err();
    assert!(format!("{e:#}").contains("cert.pem"), "{e:#}");
    let missing = fixture("missing.pem");
    let e = tls::server_config(&missing, &fixture("key.pem")).unwrap_err();
    assert!(format!("{e:#}").contains("missing.pem"), "{e:#}");
}
