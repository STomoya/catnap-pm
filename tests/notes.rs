mod common;

use catnap::config::Notes;
use catnap::core::Error;
use catnap::core::notes::{
    Note, SaveNote, archive_note, clear_clipboard, create_note, get_clipboard, get_note,
    list_notes, note_history, restore_note, restore_note_version, save_clipboard, update_note,
};
use catnap::core::store::Store;
use common::{db_path, me, raw, store};
use tempfile::TempDir;

fn cfg() -> Notes {
    Notes::default()
}

fn note(title: &str, body: &str) -> SaveNote {
    SaveNote {
        title: title.into(),
        body: body.into(),
        tags: Vec::new(),
        pinned: false,
        expected_revision: None,
        confirm_secret: false,
    }
}

fn edit(n: &Note, body: &str) -> SaveNote {
    SaveNote {
        title: n.info.title.clone(),
        body: body.into(),
        tags: n.info.tags.clone(),
        pinned: n.info.pinned,
        expected_revision: Some(n.info.revision),
        confirm_secret: false,
    }
}

async fn mk(s: &Store, c: &Notes, title: &str, body: &str) -> Note {
    create_note(s, c, &me(), note(title, body)).await.unwrap()
}

fn count(d: &TempDir, sql: &str) -> i64 {
    raw(&db_path(d)).query_row(sql, [], |r| r.get(0)).unwrap()
}

/// A GitHub-token-shaped string, built at runtime so the source holds no credential-like literal.
fn fake_token() -> String {
    ["gh", "p_", "aB3dE5gH7jK9mN1pQ2sT4vW6yZ8aB3dE5gH7j"].concat()
}

#[tokio::test]
async fn create_and_get() {
    let (_d, s) = store();
    let mut n = note("  Vim config  ", "set number\n");
    n.tags = vec!["vim".into(), "dotfiles".into()];
    n.pinned = true;
    let created = create_note(&s, &cfg(), &me(), n).await.unwrap();
    assert_eq!(created.info.title, "Vim config");
    assert_eq!(created.info.revision, 1);
    assert_eq!(created.info.size, 11);
    let got = get_note(&s, &me(), created.info.id).await.unwrap();
    assert_eq!(got.body, "set number\n");
    assert_eq!(got.info.tags, vec!["dotfiles", "vim"]);
    assert!(got.info.pinned);
    let clip = get_clipboard(&s, &me()).await.unwrap();
    assert!(
        get_note(&s, &me(), clip.info.id).await.is_err(),
        "the clipboard is not a note"
    );
}

#[tokio::test]
async fn bad_titles_rejected() {
    let (_d, s) = store();
    for t in ["", "   ", "two\nlines", &"x".repeat(201)] {
        let e = create_note(&s, &cfg(), &me(), note(t, ""))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Validation(_)), "{t:?}: {e:?}");
    }
}

#[tokio::test]
async fn duplicate_note_title_is_validation() {
    let (_d, s) = store();
    mk(&s, &cfg(), "Snippets", "a").await;
    for t in ["Snippets", "snippets", "Clipboard", "clipboard"] {
        let e = create_note(&s, &cfg(), &me(), note(t, "b"))
            .await
            .unwrap_err();
        match e {
            Error::Validation(m) => assert!(m.contains("exists"), "{t}: {m}"),
            other => panic!("{t}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn archived_title_clash_suggests_restore() {
    let (_d, s) = store();
    let n = mk(&s, &cfg(), "Old", "a").await;
    archive_note(&s, &me(), n.info.id).await.unwrap();
    let e = create_note(&s, &cfg(), &me(), note("old", "b"))
        .await
        .unwrap_err();
    match e {
        Error::Validation(m) => assert!(m.contains("restore it instead"), "{m}"),
        other => panic!("{other:?}"),
    }
    restore_note(&s, &cfg(), &me(), n.info.id).await.unwrap();
    assert!(
        get_note(&s, &me(), n.info.id)
            .await
            .unwrap()
            .info
            .archived_at
            .is_none()
    );
}

#[tokio::test]
async fn update_requires_revision() {
    let (_d, s) = store();
    let n = mk(&s, &cfg(), "N", "a").await;
    let mut e = edit(&n, "b");
    e.expected_revision = None;
    let err = update_note(&s, &cfg(), &me(), n.info.id, e)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
}

#[tokio::test]
async fn stale_update_conflicts_with_current() {
    let (_d, s) = store();
    let n = mk(&s, &cfg(), "N", "first").await;
    update_note(&s, &cfg(), &me(), n.info.id, edit(&n, "second"))
        .await
        .unwrap();
    let err = update_note(&s, &cfg(), &me(), n.info.id, edit(&n, "stale"))
        .await
        .unwrap_err();
    match err {
        Error::Conflict {
            current_revision,
            current,
            ..
        } => {
            assert_eq!(current_revision, 2);
            assert_eq!(current["body"], "second");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn identical_save_is_noop() {
    let (d, s) = store();
    let n = mk(&s, &cfg(), "N", "same").await;
    let after = update_note(&s, &cfg(), &me(), n.info.id, edit(&n, "same"))
        .await
        .unwrap();
    assert_eq!(after.info.revision, 1);
    assert_eq!(count(&d, "SELECT count(*) FROM note_versions"), 0);
}

#[tokio::test]
async fn tag_change_bumps_revision_without_version() {
    let (d, s) = store();
    let n = mk(&s, &cfg(), "N", "same").await;
    let mut e = edit(&n, "same");
    e.tags = vec!["x".into()];
    let after = update_note(&s, &cfg(), &me(), n.info.id, e).await.unwrap();
    assert_eq!(
        (after.info.revision, after.info.tags.clone()),
        (2, vec!["x".to_string()])
    );
    assert_eq!(count(&d, "SELECT count(*) FROM note_versions"), 0);
}

#[tokio::test]
async fn versions_capped_at_keep_versions() {
    let (d, s) = store();
    let c = Notes {
        keep_versions: 3,
        ..cfg()
    };
    let mut n = mk(&s, &c, "N", "v1").await;
    for i in 2..=6 {
        n = update_note(&s, &c, &me(), n.info.id, edit(&n, &format!("v{i}")))
            .await
            .unwrap();
    }
    let h = note_history(&s, &me(), n.info.id).await.unwrap();
    let revs: Vec<i64> = h.iter().map(|v| v.revision).collect();
    assert_eq!(revs, vec![5, 4, 3]);
    assert_eq!(count(&d, "SELECT count(*) FROM note_versions"), 3);
    let restored = restore_note_version(&s, &c, &me(), n.info.id, 3, n.info.revision)
        .await
        .unwrap();
    assert_eq!(restored.body, "v3");
}

#[tokio::test]
async fn per_note_quota_prunes_oldest() {
    let (_d, s) = store();
    let c = Notes {
        max_bytes: 100,
        max_total_bytes: 250,
        ..cfg()
    };
    let mut n = mk(&s, &c, "N", &"a".repeat(100)).await;
    for ch in ["b", "c", "d"] {
        n = update_note(&s, &c, &me(), n.info.id, edit(&n, &ch.repeat(100)))
            .await
            .unwrap();
    }
    let h = note_history(&s, &me(), n.info.id).await.unwrap();
    let revs: Vec<i64> = h.iter().map(|v| v.revision).collect();
    assert_eq!(
        revs,
        vec![3],
        "100 current + 100 history fits 250; older versions pruned"
    );
}

#[tokio::test]
async fn store_quota_prunes_across_notes() {
    let (_d, s) = store();
    let c = Notes {
        max_bytes: 100,
        max_total_bytes: 1000,
        max_store_bytes: 450,
        ..cfg()
    };
    let mut a = mk(&s, &c, "A", &"a".repeat(100)).await;
    a = update_note(&s, &c, &me(), a.info.id, edit(&a, &"b".repeat(100)))
        .await
        .unwrap();
    let mut b = mk(&s, &c, "B", &"c".repeat(100)).await;
    // 2 current (200) + A's version (100) = 300; this save adds B's version: 400, still fits.
    b = update_note(&s, &c, &me(), b.info.id, edit(&b, &"d".repeat(100)))
        .await
        .unwrap();
    assert_eq!(note_history(&s, &me(), a.info.id).await.unwrap().len(), 1);
    // Another version would make 500 > 450: the oldest version anywhere (A's) goes first.
    update_note(&s, &c, &me(), b.info.id, edit(&b, &"e".repeat(100)))
        .await
        .unwrap();
    assert!(note_history(&s, &me(), a.info.id).await.unwrap().is_empty());
    assert_eq!(note_history(&s, &me(), b.info.id).await.unwrap().len(), 2);
    let c2 = Notes {
        max_store_bytes: 250,
        ..c
    };
    let e = create_note(&s, &c2, &me(), note("C", &"f".repeat(100)))
        .await
        .unwrap_err();
    assert!(
        matches!(e, Error::Validation(_)),
        "current bodies alone exceed the store: {e:?}"
    );
}

#[tokio::test]
async fn over_max_bytes_rejected() {
    let (_d, s) = store();
    let c = Notes {
        max_bytes: 10,
        ..cfg()
    };
    let e = create_note(&s, &c, &me(), note("N", "12345678901"))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    let e = save_clipboard(&s, &c, &me(), "12345678901".into(), false)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn nul_rejected() {
    let (_d, s) = store();
    let e = create_note(&s, &cfg(), &me(), note("N", "a\0b"))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn too_many_tags_rejected() {
    let (_d, s) = store();
    let mut n = note("N", "");
    n.tags = (0..11).map(|i| format!("t{i}")).collect();
    assert!(matches!(
        create_note(&s, &cfg(), &me(), n).await.unwrap_err(),
        Error::Validation(_)
    ));
    for bad in ["Has Space", "-lead", &"x".repeat(33), "ünï"] {
        let mut n = note("M", "");
        n.tags = vec![bad.into()];
        let e = create_note(&s, &cfg(), &me(), n).await.unwrap_err();
        assert!(matches!(e, Error::Validation(_)), "{bad:?}: {e:?}");
    }
}

#[tokio::test]
async fn max_notes_enforced() {
    let (_d, s) = store();
    let c = Notes {
        max_notes: 2,
        ..cfg()
    };
    mk(&s, &c, "A", "").await;
    let b = mk(&s, &c, "B", "").await;
    assert!(matches!(
        create_note(&s, &c, &me(), note("C", "")).await.unwrap_err(),
        Error::Validation(_)
    ));
    archive_note(&s, &me(), b.info.id).await.unwrap();
    mk(&s, &c, "C", "").await;
    assert!(matches!(
        restore_note(&s, &c, &me(), b.info.id).await.unwrap_err(),
        Error::Validation(_)
    ));
}

#[tokio::test]
async fn secret_blocks_save_without_confirm() {
    let (d, s) = store();
    let token = fake_token();
    let e = create_note(&s, &cfg(), &me(), note("Keys", &format!("token = {token}")))
        .await
        .unwrap_err();
    match &e {
        Error::SecretSuspected { patterns } => assert_eq!(patterns.as_slice(), ["GitHub token"]),
        other => panic!("{other:?}"),
    }
    let msg = e.to_string();
    assert!(
        msg.contains("GitHub token") && !msg.contains(&token[4..]),
        "{msg}"
    );
    assert_eq!(
        count(&d, "SELECT count(*) FROM notes WHERE kind = 'note'"),
        0
    );
    let clip = get_clipboard(&s, &me()).await.unwrap();
    let e = save_clipboard(&s, &cfg(), &me(), token.clone(), false)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::SecretSuspected { .. }));
    assert_eq!(
        get_clipboard(&s, &me()).await.unwrap().info.revision,
        clip.info.revision
    );
}

#[tokio::test]
async fn confirm_secret_saves_once() {
    let (_d, s) = store();
    let token = fake_token();
    let mut n = note("Keys", &token);
    n.confirm_secret = true;
    let saved = create_note(&s, &cfg(), &me(), n).await.unwrap();
    let e = update_note(
        &s,
        &cfg(),
        &me(),
        saved.info.id,
        edit(&saved, &format!("{token}\nmore")),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::SecretSuspected { .. }), "{e:?}");
    let mut retitle = edit(&saved, &token);
    retitle.title = "Renamed".into();
    update_note(&s, &cfg(), &me(), saved.info.id, retitle)
        .await
        .unwrap();
}

#[tokio::test]
async fn secret_warning_off_skips_scan() {
    let (_d, s) = store();
    let c = Notes {
        secret_warning: false,
        ..cfg()
    };
    create_note(&s, &c, &me(), note("Keys", &fake_token()))
        .await
        .unwrap();
    save_clipboard(&s, &c, &me(), fake_token(), false)
        .await
        .unwrap();
}

#[tokio::test]
async fn list_pinned_first_then_recent() {
    let (_d, s) = store();
    let a = mk(&s, &cfg(), "A", "").await;
    let mut p = note("Pinned", "");
    p.pinned = true;
    create_note(&s, &cfg(), &me(), p).await.unwrap();
    mk(&s, &cfg(), "B", "").await;
    update_note(&s, &cfg(), &me(), a.info.id, edit(&a, "touched"))
        .await
        .unwrap();
    let titles: Vec<String> = list_notes(&s, &me(), None, None, false)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    assert_eq!(titles, vec!["Pinned", "A", "B"]);
    archive_note(&s, &me(), a.info.id).await.unwrap();
    let trash: Vec<String> = list_notes(&s, &me(), None, None, true)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    assert_eq!(trash, vec!["A"]);
}

#[tokio::test]
async fn search_and_tag_filter_exclude_clipboard() {
    let (_d, s) = store();
    save_clipboard(&s, &cfg(), &me(), "flamingo on the clipboard".into(), false)
        .await
        .unwrap();
    let mut n = note("Birds", "a flamingo note");
    n.tags = vec!["birds".into()];
    create_note(&s, &cfg(), &me(), n).await.unwrap();
    mk(&s, &cfg(), "Other", "nothing").await;
    let hits: Vec<String> = list_notes(&s, &me(), Some("flamingo"), None, false)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    assert_eq!(hits, vec!["Birds"]);
    let tagged: Vec<String> = list_notes(&s, &me(), None, Some("birds"), false)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    assert_eq!(tagged, vec!["Birds"]);
    assert!(
        list_notes(&s, &me(), Some("\"unbalanced"), None, false)
            .await
            .is_ok(),
        "phrase fallback"
    );
    let all: Vec<String> = list_notes(&s, &me(), None, None, false)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    assert!(!all.contains(&"Clipboard".to_string()));
}

#[tokio::test]
async fn clipboard_last_write_wins() {
    let (d, s) = store();
    save_clipboard(&s, &cfg(), &me(), "from laptop".into(), false)
        .await
        .unwrap();
    let c = save_clipboard(&s, &cfg(), &me(), "from phone".into(), false)
        .await
        .unwrap();
    assert_eq!(c.body, "from phone");
    assert_eq!(c.info.revision, 3);
    assert_eq!(
        count(&d, "SELECT count(*) FROM note_versions"),
        2,
        "both replaced texts kept"
    );
}

#[tokio::test]
async fn clipboard_body_stored_exactly() {
    let (_d, s) = store();
    let text = "日本語 🐱\r\n  trailing  \r\n";
    save_clipboard(&s, &cfg(), &me(), text.into(), false)
        .await
        .unwrap();
    let c = get_clipboard(&s, &me()).await.unwrap();
    assert_eq!(c.body.as_bytes(), text.as_bytes());
    assert_eq!(c.info.size, text.len() as i64);
}

#[tokio::test]
async fn clipboard_cannot_be_renamed_tagged_pinned_archived() {
    let (d, s) = store();
    let clip = get_clipboard(&s, &me()).await.unwrap();
    let id = clip.info.id;
    let mut e = edit(&clip, "x");
    e.title = "clipboard".into();
    assert!(matches!(
        update_note(&s, &cfg(), &me(), id, e).await.unwrap_err(),
        Error::NotFound(_) | Error::Validation(_)
    ));
    assert!(matches!(
        archive_note(&s, &me(), id).await.unwrap_err(),
        Error::NotFound(_) | Error::Validation(_)
    ));
    let c = raw(&db_path(&d));
    assert!(
        c.execute("UPDATE notes SET title = 'clipboard' WHERE id = ?1", [id])
            .is_err()
    );
    assert!(
        c.execute("UPDATE notes SET archived_at = 'x' WHERE id = ?1", [id])
            .is_err()
    );
    assert!(
        c.execute("UPDATE notes SET pinned = 1 WHERE id = ?1", [id])
            .is_err()
    );
    assert!(
        c.execute(
            "INSERT INTO note_tags (note_id, tag) VALUES (?1, 'x')",
            [id]
        )
        .is_err()
    );
    assert!(c.execute("DELETE FROM notes WHERE id = ?1", [id]).is_err());
}

#[tokio::test]
async fn clear_deletes_versions_unless_keep() {
    let (d, s) = store();
    save_clipboard(&s, &cfg(), &me(), "one".into(), false)
        .await
        .unwrap();
    save_clipboard(&s, &cfg(), &me(), "two".into(), false)
        .await
        .unwrap();
    let kept = clear_clipboard(&s, &cfg(), &me(), true).await.unwrap();
    assert_eq!(kept.body, "");
    assert_eq!(count(&d, "SELECT count(*) FROM note_versions"), 3);
    save_clipboard(&s, &cfg(), &me(), "three".into(), false)
        .await
        .unwrap();
    let cleared = clear_clipboard(&s, &cfg(), &me(), false).await.unwrap();
    assert_eq!(cleared.body, "");
    assert_eq!(
        count(&d, "SELECT count(*) FROM note_versions"),
        0,
        "history hard-deleted"
    );
    assert!(
        note_history(&s, &me(), cleared.info.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn notes_are_per_user() {
    let (d, s) = store();
    raw(&db_path(&d))
        .execute("INSERT INTO users (id, username) VALUES (2, 'other')", [])
        .unwrap();
    let other = catnap::core::Ctx {
        user_id: 2,
        actor: catnap::core::Actor::Me,
    };
    let n = mk(&s, &cfg(), "Mine", "").await;
    assert!(matches!(
        get_note(&s, &other, n.info.id).await.unwrap_err(),
        Error::NotFound(_)
    ));
    create_note(&s, &cfg(), &other, note("Mine", ""))
        .await
        .unwrap();
}

#[tokio::test]
async fn notes_write_no_events() {
    let (d, s) = store();
    let n = mk(&s, &cfg(), "N", "a").await;
    update_note(&s, &cfg(), &me(), n.info.id, edit(&n, "b"))
        .await
        .unwrap();
    archive_note(&s, &me(), n.info.id).await.unwrap();
    save_clipboard(&s, &cfg(), &me(), "x".into(), false)
        .await
        .unwrap();
    clear_clipboard(&s, &cfg(), &me(), false).await.unwrap();
    assert_eq!(count(&d, "SELECT count(*) FROM events"), 0);
}

#[tokio::test]
async fn trashed_note_version_cannot_be_restored() {
    let (_d, s) = store();
    let c = cfg();
    let n = mk(&s, &c, "N", "v1").await;
    let n = update_note(&s, &c, &me(), n.info.id, edit(&n, "v2"))
        .await
        .unwrap();
    archive_note(&s, &me(), n.info.id).await.unwrap();
    let e = restore_note_version(&s, &c, &me(), n.info.id, 1, n.info.revision)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    assert_eq!(get_note(&s, &me(), n.info.id).await.unwrap().body, "v2");
}
