mod common;

use catnap::cli::docs::client::{DocsClient, RemoteDoc, ToolError, resolve_token};
use catnap::cli::docs::pull::pull;
use catnap::cli::docs::push::push;
use catnap::cli::docs::state;
use catnap::cli::docs::{self as docs, DocsCmd};
use catnap::cli::{Cli, Command};
use catnap::core::auth::Scope;
use catnap::core::store::Store;
use catnap::web;
use clap::Parser;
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

fn rd(dir: &TempDir, p: &str) -> String {
    std::fs::read_to_string(dir.path().join(p)).unwrap()
}

async fn put(c: &DocsClient, p: &str, content: &str, rev: Option<i64>) -> i64 {
    c.write("CAT", p, content, rev).await.unwrap().unwrap()
}

#[tokio::test]
async fn pull_writes_tree_and_state() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    put(&c, "spec/b.md", "B", None).await;
    let dir = TempDir::new().unwrap();
    let r = pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["a.md", "spec/b.md"]);
    assert!(r.ok());
    assert_eq!(rd(&dir, "a.md"), "A");
    assert_eq!(rd(&dir, "spec/b.md"), "B");
    let st = state::load(dir.path(), "CAT").unwrap();
    assert_eq!(st.files["a.md"].revision, 1);
    assert_eq!(st.files["spec/b.md"].sha256, state::sha256_hex(b"B"));
}

#[tokio::test]
async fn pull_again_is_unchanged() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    put(&c, "spec/b.md", "B", None).await;
    let dir = TempDir::new().unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    let r = pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert!(r.written.is_empty());
    assert_eq!(r.unchanged.len(), 2);
}

#[tokio::test]
async fn pull_updates_changed_document() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    put(&c, "a.md", "A2", Some(1)).await;
    let r = pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["a.md"]);
    assert_eq!(rd(&dir, "a.md"), "A2");
    assert_eq!(
        state::load(dir.path(), "CAT").unwrap().files["a.md"].revision,
        2
    );
}

#[tokio::test]
async fn pull_skips_locally_edited_file() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    std::fs::write(dir.path().join("a.md"), "local edit").unwrap();
    put(&c, "a.md", "server edit", Some(1)).await;
    let r = pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert!(!r.ok());
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.skipped[0].0, "a.md");
    assert_eq!(rd(&dir, "a.md"), "local edit");
    let r = pull(&c, "CAT", dir.path(), true).await.unwrap();
    assert!(r.ok());
    assert_eq!(rd(&dir, "a.md"), "server edit");
}

#[tokio::test]
async fn pull_skips_unknown_local_file_that_differs() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.md"), "mine").unwrap();
    let r = pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(rd(&dir, "a.md"), "mine");
}

#[tokio::test]
async fn pull_never_deletes() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("x.md"), "local only").unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(rd(&dir, "x.md"), "local only");
}

fn wr(dir: &TempDir, p: &str, content: &[u8]) {
    let f = dir.path().join(p);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(f, content).unwrap();
}

async fn server(c: &DocsClient, p: &str) -> (String, i64) {
    c.read("CAT", p).await.unwrap()
}

#[tokio::test]
async fn push_creates_new_files() {
    let (_d, _s, c) = client().await;
    let dir = TempDir::new().unwrap();
    wr(&dir, "a.md", b"A");
    wr(&dir, "spec/b.md", b"B");
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["a.md", "spec/b.md"]);
    assert_eq!(server(&c, "spec/b.md").await, ("B".into(), 1));
    let st = state::load(dir.path(), "CAT").unwrap();
    assert_eq!(st.files["a.md"].revision, 1);
}

#[tokio::test]
async fn push_skips_unchanged() {
    let (_d, _s, c) = client().await;
    let dir = TempDir::new().unwrap();
    wr(&dir, "a.md", b"A");
    wr(&dir, "spec/b.md", b"B");
    push(&c, "CAT", dir.path(), false).await.unwrap();
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert!(r.written.is_empty());
    assert_eq!(r.unchanged.len(), 2);
    assert_eq!(server(&c, "a.md").await.1, 1);
}

#[tokio::test]
async fn push_uploads_edit() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    wr(&dir, "a.md", b"A edited");
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["a.md"]);
    assert_eq!(server(&c, "a.md").await, ("A edited".into(), 2));
}

#[tokio::test]
async fn push_refuses_server_change() {
    let (_d, _s, c) = client().await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    put(&c, "a.md", "server", Some(1)).await;
    wr(&dir, "a.md", b"local");
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert!(!r.ok());
    assert_eq!(r.skipped[0].0, "a.md");
    assert!(r.skipped[0].1.contains("--force"), "{:?}", r.skipped);
    assert_eq!(server(&c, "a.md").await.0, "server");
    let r = push(&c, "CAT", dir.path(), true).await.unwrap();
    assert!(r.ok(), "{:?}", r.skipped);
    assert_eq!(server(&c, "a.md").await, ("local".into(), 3));
}

#[tokio::test]
async fn push_lists_invalid_files() {
    let (_d, _s, c) = client().await;
    let dir = TempDir::new().unwrap();
    wr(&dir, "ok.md", b"fine");
    wr(&dir, "bad\\name.md", b"x");
    wr(&dir, "binary.bin", &[0xff, 0xfe, 0x00]);
    wr(&dir, "big.md", &vec![b'a'; 512 * 1024 + 1]);
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["ok.md"]);
    let mut bad: Vec<&str> = r.skipped.iter().map(|(p, _)| p.as_str()).collect();
    bad.sort();
    assert_eq!(bad, ["bad\\name.md", "big.md", "binary.bin"]);
    assert_eq!(c.list("CAT").await.unwrap().len(), 1);
}

#[tokio::test]
async fn push_nfd_name_no_duplicate() {
    let (_d, _s, c) = client().await;
    put(&c, "caf\u{e9}.md", "v1", None).await;
    let dir = TempDir::new().unwrap();
    pull(&c, "CAT", dir.path(), false).await.unwrap();
    std::fs::remove_file(dir.path().join("caf\u{e9}.md")).unwrap();
    wr(&dir, "cafe\u{301}.md", b"v2");
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["caf\u{e9}.md"]);
    assert_eq!(c.list("CAT").await.unwrap().len(), 1);
    assert_eq!(server(&c, "caf\u{e9}.md").await.0, "v2");
}

#[tokio::test]
async fn push_waits_out_rate_limit() {
    let (_d, _s, c) = client().await;
    let dir = TempDir::new().unwrap();
    for i in 0..22 {
        wr(&dir, &format!("f{i:02}.md"), format!("{i}").as_bytes());
    }
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert!(r.ok(), "{:?}", r.skipped);
    assert_eq!(r.written.len(), 22);
    assert_eq!(c.list("CAT").await.unwrap().len(), 22);
}

#[test]
fn docs_cmd_parses() {
    let cli = Cli::try_parse_from(["catnap", "docs", "push", "CAT", "./d", "--force"]).unwrap();
    let Some(Command::Docs {
        action: DocsCmd::Push(a),
    }) = cli.command
    else {
        panic!("not a docs push");
    };
    assert_eq!(a.project, "CAT");
    assert_eq!(a.dir, std::path::PathBuf::from("./d"));
    assert!(a.force);
    assert!(Cli::try_parse_from(["catnap", "docs", "pull", "CAT", "d", "--token", "x"]).is_err());
}

#[tokio::test]
async fn docs_needs_no_config() {
    let cli = Cli::try_parse_from([
        "catnap",
        "--config",
        "/nonexistent/catnap.toml",
        "docs",
        "pull",
        "CAT",
        "/nonexistent/dir",
        "--url",
        "http://127.0.0.1:1",
    ])
    .unwrap();
    let e = format!("{:#}", catnap::cli::run(cli).await.unwrap_err());
    assert!(!e.contains("catnap.toml"), "{e}");
}

#[tokio::test]
async fn docs_missing_token_names_sources() {
    let home = TempDir::new().unwrap();
    let h = home.path().to_string_lossy().into_owned();
    let cmd = DocsCmd::Pull(docs::Args {
        project: "CAT".into(),
        dir: home.path().join("d"),
        url: "http://127.0.0.1:1".into(),
        force: false,
    });
    let e = docs::run(cmd, &env_of(&[("HOME", &h)]))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("CATNAP_TOKEN"), "{e}");
}

#[tokio::test]
async fn run_reports_and_exit_status() {
    let (_d, _s, url, t) = spawn().await;
    let dir = TempDir::new().unwrap();
    wr(&dir, "ok.md", b"fine");
    wr(&dir, "bad.bin", &[0xff]);
    let cmd = DocsCmd::Push(docs::Args {
        project: "CAT".into(),
        dir: dir.path().to_path_buf(),
        url,
        force: false,
    });
    assert!(
        !docs::run(cmd, &env_of(&[("CATNAP_TOKEN", &t)]))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn push_uploads_dotfiles_but_not_vcs_or_state() {
    let (_d, _s, c) = client().await;
    let dir = TempDir::new().unwrap();
    wr(&dir, ".hidden.md", b"h");
    wr(&dir, "notes/.draft.md", b"d");
    wr(&dir, ".git/config", b"x");
    wr(&dir, ".DS_Store", b"x");
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, [".hidden.md", "notes/.draft.md"]);
    assert!(r.ok(), "{:?}", r.skipped);
}

#[tokio::test]
async fn pull_skips_documents_differing_only_by_unicode_case() {
    let (_d, _s, c) = client().await;
    put(&c, "\u{c9}.md", "upper", None).await;
    put(&c, "\u{e9}.md", "lower", None).await;
    put(&c, "a.md", "A", None).await;
    let dir = TempDir::new().unwrap();
    let r = pull(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["a.md"]);
    let mut bad: Vec<&str> = r.skipped.iter().map(|(p, _)| p.as_str()).collect();
    bad.sort();
    assert_eq!(bad, ["\u{c9}.md", "\u{e9}.md"]);
    assert!(r.skipped[0].1.contains("letter case"), "{:?}", r.skipped);
    assert!(!dir.path().join("\u{e9}.md").exists());
}

#[tokio::test]
async fn failed_first_push_does_not_lock_the_directory() {
    let (_d, _s, c) = client().await;
    let dir = TempDir::new().unwrap();
    wr(&dir, "a.md", b"A");
    assert!(push(&c, "cat", dir.path(), false).await.is_err());
    let r = push(&c, "CATT", dir.path(), false).await.unwrap();
    assert!(!r.ok());
    let r = push(&c, "CAT", dir.path(), false).await.unwrap();
    assert_eq!(r.written, ["a.md"]);
}
