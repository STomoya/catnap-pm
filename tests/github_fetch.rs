mod common;

use catnap::core::links::{FetchOutcome, GithubFetch, LinkKind};
use catnap::github::Client;
use common::gh_mock::GhMock;
use serde_json::json;

const SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";

fn client(m: &GhMock) -> Client {
    Client::new(&m.url(), Some("t0k".into())).unwrap()
}

fn found(o: FetchOutcome) -> catnap::core::links::Fetched {
    match o {
        FetchOutcome::Found(f) => f,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn pr_merged_state() {
    let m = GhMock::start().await;
    m.on(
        "/repos/o/r/pulls/7",
        200,
        &[("etag", "\"p7\"")],
        &json!({"number":7,"title":"Fix login","state":"closed","merged_at":"2026-12-01T00:00:00Z","html_url":"https://github.com/o/r/pull/7"}).to_string(),
    );
    let f = found(client(&m).fetch("o/r", LinkKind::Pr, "7").await);
    assert_eq!(f.external_id, "7");
    assert_eq!(f.title, "Fix login");
    assert_eq!(f.state.as_deref(), Some("merged"));
    assert_eq!(f.url, "https://github.com/o/r/pull/7");
    assert!(f.is_pr);
    assert_eq!(f.etag.as_deref(), Some("\"p7\""));
}

#[tokio::test]
async fn pr_closed_unmerged_state() {
    let m = GhMock::start().await;
    m.json(
        "/repos/o/r/pulls/7",
        json!({"number":7,"title":"x","state":"closed","merged_at":null,"html_url":"u"}),
    );
    let f = found(client(&m).fetch("o/r", LinkKind::Pr, "7").await);
    assert_eq!(f.state.as_deref(), Some("closed"));
}

#[tokio::test]
async fn issue_marks_pull_request() {
    let m = GhMock::start().await;
    m.json(
        "/repos/o/r/issues/3",
        json!({"number":3,"title":"Bug","state":"open","html_url":"u3"}),
    );
    m.json(
        "/repos/o/r/issues/4",
        json!({"number":4,"title":"PR","state":"open","html_url":"u4","pull_request":{"url":"x"}}),
    );
    let c = client(&m);
    let a = found(c.fetch("o/r", LinkKind::Issue, "3").await);
    assert!(!a.is_pr);
    assert_eq!(a.state.as_deref(), Some("open"));
    assert!(found(c.fetch("o/r", LinkKind::Issue, "4").await).is_pr);
}

#[tokio::test]
async fn commit_resolves_full_sha_and_first_line() {
    let m = GhMock::start().await;
    m.json(
        "/repos/o/r/commits/abcdef1",
        json!({"sha": SHA.to_uppercase(),"html_url":"uc","commit":{"message":"Fix the thing\n\nLong body"}}),
    );
    let f = found(client(&m).fetch("o/r", LinkKind::Commit, "abcdef1").await);
    assert_eq!(f.external_id, SHA);
    assert_eq!(f.title, "Fix the thing");
    assert_eq!(f.state, None);
}

#[tokio::test]
async fn commit_422_is_ambiguous_and_404_not_found() {
    let m = GhMock::start().await;
    m.on(
        "/repos/o/r/commits/abcdef1",
        422,
        &[],
        r#"{"message":"short SHA abcdef1 is ambiguous"}"#,
    );
    m.on(
        "/repos/o/r/commits/fedcba9",
        422,
        &[],
        r#"{"message":"No commit found for SHA: fedcba9"}"#,
    );
    m.on(
        &format!("/repos/o/r/commits/{SHA}"),
        422,
        &[],
        r#"{"message":"Unprocessable"}"#,
    );
    let sha256 = "a".repeat(64);
    m.on(
        &format!("/repos/o/r/commits/{sha256}"),
        422,
        &[],
        r#"{"message":"Unprocessable"}"#,
    );
    let c = client(&m);
    assert!(matches!(
        c.fetch("o/r", LinkKind::Commit, &sha256).await,
        FetchOutcome::NotFound
    ));
    assert!(matches!(
        c.fetch("o/r", LinkKind::Commit, "abcdef1").await,
        FetchOutcome::Ambiguous
    ));
    assert!(matches!(
        c.fetch("o/r", LinkKind::Commit, "fedcba9").await,
        FetchOutcome::NotFound
    ));
    assert!(matches!(
        c.fetch("o/r", LinkKind::Commit, SHA).await,
        FetchOutcome::NotFound
    ));
    assert!(matches!(
        c.fetch("o/r", LinkKind::Pr, "99").await,
        FetchOutcome::NotFound
    ));
}

#[tokio::test]
async fn server_error_is_unavailable() {
    let m = GhMock::start().await;
    m.on("/repos/o/r/issues/3", 503, &[], "");
    match client(&m).fetch("o/r", LinkKind::Issue, "3").await {
        FetchOutcome::Unavailable(r) => assert!(r.contains("503"), "{r}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn no_token_is_unavailable_with_reason() {
    let m = GhMock::start().await;
    let c = Client::new(&m.url(), None).unwrap();
    match c.fetch("o/r", LinkKind::Issue, "3").await {
        FetchOutcome::Unavailable(r) => assert_eq!(r, "GitHub sync is off: no token configured"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn long_commit_title_is_truncated() {
    let m = GhMock::start().await;
    let long = "x".repeat(300);
    m.json(
        "/repos/o/r/commits/abcdef1",
        json!({"sha": SHA,"html_url":"uc","commit":{"message": long}}),
    );
    let f = found(client(&m).fetch("o/r", LinkKind::Commit, "abcdef1").await);
    assert_eq!(f.title.chars().count(), 200);
}
