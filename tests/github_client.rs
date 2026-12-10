mod common;

use std::time::Duration;

use catnap::github::{Client, GhError, Resp};
use common::gh_mock::GhMock;

const T: Duration = Duration::from_secs(5);

fn client(m: &GhMock) -> Client {
    Client::new(&m.url(), Some("t0k".into())).unwrap()
}

#[tokio::test]
async fn ok_returns_body_etag_and_next() {
    let m = GhMock::start().await;
    let next = format!("{}/x?page=2", m.url());
    let link = format!(
        "<{next}>; rel=\"next\", <{}/x?page=9>; rel=\"last\"",
        m.url()
    );
    m.on(
        "/x",
        200,
        &[("etag", "\"abc\""), ("link", &link)],
        r#"{"a":1}"#,
    );
    match client(&m).get("/x", None, T).await.unwrap() {
        Resp::Ok {
            body,
            etag,
            next: n,
        } => {
            assert_eq!(body["a"], 1);
            assert_eq!(etag.as_deref(), Some("\"abc\""));
            assert_eq!(n.as_deref(), Some(next.as_str()));
        }
        other => panic!("{other:?}"),
    }
    let r = &m.requests()[0];
    assert_eq!(r.authorization.as_deref(), Some("Bearer t0k"));
    assert_eq!(r.if_none_match, None);
}

#[tokio::test]
async fn not_modified_sends_if_none_match() {
    let m = GhMock::start().await;
    m.on("/x", 304, &[], "");
    let r = client(&m).get("/x", Some("\"abc\""), T).await.unwrap();
    assert!(matches!(r, Resp::NotModified), "{r:?}");
    assert_eq!(m.requests()[0].if_none_match.as_deref(), Some("\"abc\""));
}

#[tokio::test]
async fn not_found_maps() {
    let m = GhMock::start().await;
    m.on("/c", 422, &[], r#"{"message":"No commit found"}"#);
    let c = client(&m);
    assert!(matches!(
        c.get("/nope", None, T).await.unwrap(),
        Resp::NotFound
    ));
    match c.get("/c", None, T).await.unwrap() {
        Resp::Unprocessable(msg) => assert_eq!(msg, "No commit found"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn rate_limit_403_uses_reset() {
    let m = GhMock::start().await;
    let reset = (jiff::Timestamp::now().as_second() + 90).to_string();
    m.on(
        "/x",
        403,
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
        ],
        "{}",
    );
    match client(&m).get("/x", None, T).await {
        Err(GhError::RateLimited { retry_after_secs }) => {
            assert!((85..=95).contains(&retry_after_secs), "{retry_after_secs}")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn rate_limit_429_uses_retry_after() {
    let m = GhMock::start().await;
    m.on("/x", 429, &[("retry-after", "30")], "{}");
    assert!(matches!(
        client(&m).get("/x", None, T).await,
        Err(GhError::RateLimited {
            retry_after_secs: 30
        })
    ));
}

#[tokio::test]
async fn plain_403_is_status() {
    let m = GhMock::start().await;
    m.on("/x", 403, &[], "{}");
    assert!(matches!(
        client(&m).get("/x", None, T).await,
        Err(GhError::Status(403))
    ));
}

#[tokio::test]
async fn server_error_maps() {
    let m = GhMock::start().await;
    m.on("/x", 502, &[], "");
    assert!(matches!(
        client(&m).get("/x", None, T).await,
        Err(GhError::Status(502))
    ));
}

#[tokio::test]
async fn unauthorized_is_unavailable() {
    let m = GhMock::start().await;
    m.on("/x", 401, &[], "{}");
    let e = client(&m).get("/x", None, T).await.unwrap_err();
    assert!(matches!(e, GhError::Status(401)));
    assert!(e.to_string().contains("401"), "{e}");
}

#[tokio::test]
async fn unreachable_is_network() {
    let c = Client::new("http://127.0.0.1:1", Some("t0k".into())).unwrap();
    assert!(matches!(
        c.get("/x", None, T).await,
        Err(GhError::Network(_))
    ));
}

#[tokio::test]
async fn no_token_makes_no_request() {
    let m = GhMock::start().await;
    let c = Client::new(&m.url(), None).unwrap();
    assert!(!c.enabled());
    let e = c.get("/x", None, T).await.unwrap_err();
    assert!(matches!(e, GhError::Off));
    assert_eq!(e.to_string(), "GitHub sync is off: no token configured");
    assert!(m.requests().is_empty());
}

#[tokio::test]
async fn foreign_next_link_not_followed() {
    let m = GhMock::start().await;
    let c = client(&m);
    assert!(matches!(
        c.get("https://evil.example/x", None, T).await,
        Err(GhError::Network(_))
    ));
    assert!(matches!(
        c.get(&format!("{}.evil.example/x", m.url()), None, T).await,
        Err(GhError::Network(_))
    ));
    assert!(m.requests().is_empty());
    m.on("/y", 200, &[], "{}");
    assert!(matches!(
        c.get(&format!("{}/y", m.url()), None, T).await,
        Ok(Resp::Ok { .. })
    ));
}

#[tokio::test]
async fn debug_hides_token() {
    let m = GhMock::start().await;
    assert!(!format!("{:?}", client(&m)).contains("t0k"));
}

fn env_of(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> + use<> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

#[test]
fn token_from_file_env() {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    std::io::Write::write_all(&mut f, b"ghp_x\n").unwrap();
    let env = env_of(&[(
        "CATNAP_GITHUB_TOKEN_FILE",
        f.path().to_str().unwrap().into(),
    )]);
    let t = catnap::github::token_from("CATNAP_GITHUB_TOKEN", &env).unwrap();
    assert_eq!(t.as_deref(), Some("ghp_x"));
}

#[test]
fn token_env_wins_over_file() {
    let env = env_of(&[
        ("CATNAP_GITHUB_TOKEN", "ghp_env".into()),
        ("CATNAP_GITHUB_TOKEN_FILE", "/nonexistent".into()),
    ]);
    let t = catnap::github::token_from("CATNAP_GITHUB_TOKEN", &env).unwrap();
    assert_eq!(t.as_deref(), Some("ghp_env"));
}

#[test]
fn unreadable_token_file_errors() {
    let env = env_of(&[("CATNAP_GITHUB_TOKEN_FILE", "/nonexistent/token".into())]);
    let e = catnap::github::token_from("CATNAP_GITHUB_TOKEN", &env).unwrap_err();
    assert!(e.to_string().contains("CATNAP_GITHUB_TOKEN_FILE"), "{e}");
}
