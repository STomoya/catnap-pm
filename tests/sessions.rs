mod common;

use catnap::core::Error;
use catnap::core::auth;
use catnap::core::sessions::{self, csrf_token};
use jiff::{SignedDuration, Timestamp};

const PW: &str = "correct horse";

async fn with_password() -> (tempfile::TempDir, catnap::core::store::Store) {
    let (d, s) = common::store();
    auth::set_password(&s, 1, auth::hash_password(PW).unwrap())
        .await
        .unwrap();
    (d, s)
}

fn t0() -> Timestamp {
    Timestamp::now()
}

fn later(t: Timestamp, minutes: i64) -> Timestamp {
    t + SignedDuration::from_mins(minutes)
}

fn expires_at(d: &tempfile::TempDir) -> String {
    common::raw(&common::db_path(d))
        .query_row("SELECT expires_at FROM sessions", [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn login_with_correct_password_creates_session() {
    let (_d, s) = with_password().await;
    let now = t0();
    let new = sessions::login(&s, PW.into(), now).await.unwrap();
    assert_eq!(new.user_id, 1);
    let found = sessions::lookup(&s, &new.token, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.user_id, 1);
}

#[tokio::test]
async fn login_wrong_password_rejected() {
    let (_d, s) = with_password().await;
    let e = sessions::login(&s, "nope".into(), t0()).await.unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn login_disabled_without_password() {
    let (_d, s) = common::store();
    let e = sessions::login(&s, "".into(), t0()).await.unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn token_stored_hashed() {
    let (d, s) = with_password().await;
    let new = sessions::login(&s, PW.into(), t0()).await.unwrap();
    let hash: String = common::raw(&common::db_path(&d))
        .query_row("SELECT token_hash FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_ne!(hash, new.token);
    assert_eq!(hash.len(), 64);
    assert!(new.token.len() >= 43);
}

#[tokio::test]
async fn lookup_extends_at_most_hourly() {
    let (d, s) = with_password().await;
    let now = t0();
    let new = sessions::login(&s, PW.into(), now).await.unwrap();
    let first = expires_at(&d);
    sessions::lookup(&s, &new.token, later(now, 30))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(expires_at(&d), first);
    sessions::lookup(&s, &new.token, later(now, 61))
        .await
        .unwrap()
        .unwrap();
    assert!(expires_at(&d) > first);
}

#[tokio::test]
async fn expired_session_not_found() {
    let (_d, s) = with_password().await;
    let now = t0();
    let new = sessions::login(&s, PW.into(), now).await.unwrap();
    let gone = sessions::lookup(&s, &new.token, later(now, 31 * 24 * 60))
        .await
        .unwrap();
    assert!(gone.is_none());
}

#[tokio::test]
async fn unknown_token_not_found() {
    let (_d, s) = with_password().await;
    assert!(sessions::lookup(&s, "nope", t0()).await.unwrap().is_none());
}

#[tokio::test]
async fn logout_removes_session() {
    let (_d, s) = with_password().await;
    let now = t0();
    let new = sessions::login(&s, PW.into(), now).await.unwrap();
    sessions::logout(&s, &new.token).await.unwrap();
    assert!(
        sessions::lookup(&s, &new.token, now)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn purge_removes_only_expired() {
    let (d, s) = with_password().await;
    let now = t0();
    sessions::login(&s, PW.into(), later(now, -40 * 24 * 60))
        .await
        .unwrap();
    let live = sessions::login(&s, PW.into(), now).await.unwrap();
    assert_eq!(sessions::purge_expired(&s, now).await.unwrap(), 1);
    let n: i64 = common::raw(&common::db_path(&d))
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
    assert!(
        sessions::lookup(&s, &live.token, now)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn disabled_user_session_not_found() {
    let (d, s) = with_password().await;
    let now = t0();
    let new = sessions::login(&s, PW.into(), now).await.unwrap();
    common::raw(&common::db_path(&d))
        .execute("UPDATE users SET disabled_at = 'x' WHERE id = 1", [])
        .unwrap();
    assert!(
        sessions::lookup(&s, &new.token, now)
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn csrf_token_is_stable_and_distinct() {
    assert_eq!(csrf_token("a"), csrf_token("a"));
    assert_ne!(csrf_token("a"), csrf_token("b"));
    assert_eq!(csrf_token("a").len(), 64);
}

#[test]
fn constant_time_eq_works() {
    assert!(sessions::constant_time_eq("abc", "abc"));
    assert!(!sessions::constant_time_eq("abc", "abd"));
    assert!(!sessions::constant_time_eq("abc", "ab"));
}
