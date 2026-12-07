mod common;

use std::os::unix::fs::PermissionsExt;

use catnap::core::Actor;
use catnap::core::auth::{
    Scope, authenticate_token, bootstrap_password, create_token, hash_password, list_tokens,
    revoke_token, set_password, verify_password,
};
use catnap::core::store::Store;
use common::{db_path, me, new_task, opts, project, raw, store};

#[tokio::test]
async fn token_format() {
    let (d, s) = store();
    let t = create_token(&s, 1, "claude-code", Scope::Write)
        .await
        .unwrap();
    assert!(t.plaintext.starts_with("catnap_"));
    assert_eq!(t.plaintext.len(), 7 + 43);
    assert!(
        t.plaintext[7..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    );
    assert_eq!(t.info.prefix, &t.plaintext[..12]);
    assert_eq!(t.info.scope, Scope::Write);
    let stored: String = raw(&db_path(&d))
        .query_row("SELECT token_hash FROM api_tokens", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored.len(), 64);
    assert!(!t.plaintext.contains(&stored) && stored != t.plaintext);
    let other = create_token(&s, 1, "other", Scope::Read).await.unwrap();
    assert_ne!(other.plaintext, t.plaintext);
}

#[tokio::test]
async fn token_name_rules() {
    let (_d, s) = store();
    for bad in ["Bad", "-x", "_x", "", "a b", "x!", &"a".repeat(41)] {
        let e = create_token(&s, 1, bad, Scope::Read).await.unwrap_err();
        assert_eq!(e.code(), "validation", "{bad:?}");
    }
    for ok in ["claude-code", "docs_cli", "a", "9lives", &"a".repeat(40)] {
        create_token(&s, 1, ok, Scope::Read).await.unwrap();
    }
}

#[tokio::test]
async fn live_name_unique_but_reusable_after_revoke() {
    let (_d, s) = store();
    create_token(&s, 1, "bot", Scope::Write).await.unwrap();
    assert_eq!(
        create_token(&s, 1, "bot", Scope::Write)
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
    revoke_token(&s, 1, "bot").await.unwrap();
    assert_eq!(
        revoke_token(&s, 1, "bot").await.unwrap_err().code(),
        "not_found"
    );
    create_token(&s, 1, "bot", Scope::Read).await.unwrap();
    let list = list_tokens(&s, 1).await.unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].revoked_at.is_some() && list[1].revoked_at.is_none());
}

#[tokio::test]
async fn authenticate_valid_revoked_unknown() {
    let (_d, s) = store();
    let t = create_token(&s, 1, "bot", Scope::Read).await.unwrap();
    let (ctx, scope) = authenticate_token(&s, &t.plaintext).await.unwrap().unwrap();
    assert_eq!(
        (ctx.user_id, ctx.actor, scope),
        (1, Actor::Agent("bot".into()), Scope::Read)
    );
    assert!(
        authenticate_token(&s, "catnap_nope")
            .await
            .unwrap()
            .is_none()
    );
    assert!(authenticate_token(&s, "").await.unwrap().is_none());
    revoke_token(&s, 1, "bot").await.unwrap();
    assert!(
        authenticate_token(&s, &t.plaintext)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn authenticate_refuses_disabled_user() {
    let (d, s) = store();
    let t = create_token(&s, 1, "bot", Scope::Read).await.unwrap();
    raw(&db_path(&d))
        .execute(
            "UPDATE users SET disabled_at = '2026-01-01T00:00:00.000Z'",
            [],
        )
        .unwrap();
    assert!(
        authenticate_token(&s, &t.plaintext)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn authenticate_records_last_used() {
    let (_d, s) = store();
    let t = create_token(&s, 1, "bot", Scope::Read).await.unwrap();
    assert!(list_tokens(&s, 1).await.unwrap()[0].last_used_at.is_none());
    authenticate_token(&s, &t.plaintext).await.unwrap();
    let first = list_tokens(&s, 1).await.unwrap()[0].last_used_at.clone();
    assert!(first.is_some());
    authenticate_token(&s, &t.plaintext).await.unwrap();
    assert_eq!(list_tokens(&s, 1).await.unwrap()[0].last_used_at, first);
}

#[test]
fn password_roundtrip() {
    let phc = hash_password("correct horse").unwrap();
    assert!(phc.starts_with("$argon2id$"), "{phc}");
    assert!(verify_password("correct horse", &phc));
    assert!(!verify_password("wrong", &phc));
    assert!(!verify_password("correct horse", "not a phc string"));
}

#[tokio::test]
async fn set_and_bootstrap_password() {
    let (d, s) = store();
    let stored = |d: &tempfile::TempDir| -> Option<String> {
        raw(&db_path(d))
            .query_row("SELECT password_hash FROM users WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let a = hash_password("a").unwrap();
    let b = hash_password("b").unwrap();
    assert_eq!(
        bootstrap_password(&s, "$pbkdf2-sha256$x")
            .await
            .unwrap_err()
            .code(),
        "validation"
    );
    bootstrap_password(&s, &a).await.unwrap();
    assert_eq!(stored(&d).as_deref(), Some(a.as_str()));
    bootstrap_password(&s, &b).await.unwrap();
    assert_eq!(
        stored(&d).as_deref(),
        Some(a.as_str()),
        "bootstrap must not overwrite"
    );
    set_password(&s, 1, b.clone()).await.unwrap();
    assert_eq!(stored(&d).as_deref(), Some(b.as_str()));
}

#[tokio::test]
async fn backup_mode_and_refuses_existing() {
    let (d, s) = store();
    project(&s, "CAT").await;
    for i in 0..5 {
        catnap::core::tasks::create_task(&s, &me(), new_task("CAT", &format!("t{i}")))
            .await
            .unwrap();
    }
    assert!(db_path(&d).with_extension("db-wal").exists());
    let dest = d.path().join("backup.db");
    s.backup_to(&dest).await.unwrap();
    assert_eq!(
        std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let n: i64 = raw(&dest)
        .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 5);
    assert!(s.backup_to(&dest).await.is_err());
    let reopened = Store::open(&dest, opts());
    assert!(reopened.is_ok());
}

#[tokio::test]
async fn truncated_hash_rejected() {
    let (_d, s) = store();
    let full = hash_password("pw").unwrap();
    let without_hash = full.rsplit_once('$').unwrap().0.to_string();
    for bad in [
        "$argon2id",
        "$argon2id$v=19$m=19456,t=2,p=1",
        without_hash.as_str(),
    ] {
        assert_eq!(
            bootstrap_password(&s, bad).await.unwrap_err().code(),
            "validation",
            "{bad}"
        );
        assert_eq!(
            set_password(&s, 1, bad.to_string())
                .await
                .unwrap_err()
                .code(),
            "validation"
        );
    }
}
