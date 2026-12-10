mod common;

use catnap::cli::docs::client::{DocsClient, RemoteDoc, ToolError, resolve_token};
use catnap::core::auth::Scope;
use catnap::core::store::Store;
use catnap::web;
use common::mcp::{config, token};
use tempfile::TempDir;

async fn spawn() -> (TempDir, Store, String, String) {
    let (d, s) = common::store();
    common::project(&s, "CAT").await;
    let t = token(&s, "docs-cli", Scope::Write).await;
    let cfg = config(&d, &[("CATNAP_ALLOWED_HOSTS", "127.0.0.1")]);
    let app = web::router(s.clone(), &cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (d, s, format!("http://{addr}"), t)
}

async fn client() -> (TempDir, Store, DocsClient) {
    let (d, s, url, t) = spawn().await;
    let c = DocsClient::connect(&url, &t).await.unwrap();
    (d, s, c)
}

#[tokio::test]
async fn client_write_read_list() {
    let (_d, _s, c) = client().await;
    let w = c.write("CAT", "spec/a.md", "hello", None).await.unwrap();
    assert_eq!(w.unwrap(), 1);
    assert_eq!(
        c.read("CAT", "spec/a.md").await.unwrap(),
        ("hello".to_string(), 1)
    );
    assert_eq!(
        c.list("CAT").await.unwrap(),
        vec![RemoteDoc {
            path: "spec/a.md".into(),
            revision: 1,
            size: 5
        }]
    );
}

#[tokio::test]
async fn client_conflict_is_typed() {
    let (_d, _s, c) = client().await;
    c.write("CAT", "a.md", "one", None).await.unwrap().unwrap();
    let e = c.write("CAT", "a.md", "two", Some(7)).await.unwrap();
    assert!(
        matches!(
            e,
            Err(ToolError::Conflict {
                current_revision: 1,
                ..
            })
        ),
        "{e:?}"
    );
}

#[tokio::test]
async fn client_rejected_path() {
    let (_d, _s, c) = client().await;
    let e = c.write("CAT", "a/../b", "x", None).await.unwrap();
    assert!(
        matches!(&e, Err(ToolError::Rejected { code, .. }) if code == "validation"),
        "{e:?}"
    );
}

#[tokio::test]
async fn client_bad_token_errors() {
    let (_d, _s, url, _t) = spawn().await;
    let r = match DocsClient::connect(&url, "nope").await {
        Err(e) => Err(e),
        Ok(c) => c.list("CAT").await.map(|_| ()),
    };
    let msg = format!("{:#}", r.unwrap_err()).to_lowercase();
    assert!(msg.contains("401") || msg.contains("unauthorized"), "{msg}");
}

fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let v: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |k| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

#[test]
fn resolve_token_prefers_env() {
    let home = TempDir::new().unwrap();
    let h = home.path().to_string_lossy().into_owned();
    let t = resolve_token(&env_of(&[("CATNAP_TOKEN", "abc\n"), ("HOME", &h)])).unwrap();
    assert_eq!(t, "abc");
}

#[test]
fn resolve_token_reads_file() {
    let home = TempDir::new().unwrap();
    let dir = home.path().join(".config/catnap");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agent-token"), "filetok\n").unwrap();
    let h = home.path().to_string_lossy().into_owned();
    assert_eq!(resolve_token(&env_of(&[("HOME", &h)])).unwrap(), "filetok");
}

#[test]
fn resolve_token_missing_names_sources() {
    let home = TempDir::new().unwrap();
    let h = home.path().to_string_lossy().into_owned();
    let e = resolve_token(&env_of(&[("HOME", &h), ("CATNAP_TOKEN", " ")]))
        .unwrap_err()
        .to_string();
    assert!(e.contains("CATNAP_TOKEN"), "{e}");
    assert!(e.contains(".config/catnap/agent-token"), "{e}");
}
