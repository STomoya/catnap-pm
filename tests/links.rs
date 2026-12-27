mod common;

use std::collections::HashMap;
use std::sync::Mutex;

use catnap::core::Error;
use catnap::core::links::{
    FetchOutcome, Fetched, GithubFetch, LinkKind, LinkRequest, Source, link_github, remove_link,
};
use catnap::core::store::Store;
use catnap::core::tasks::{create_task, get_task};
use common::{db_path, key, me, new_task, project, raw, store};
use tempfile::TempDir;

const SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";
const SHA256: &str = "abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890";

#[derive(Default)]
struct FakeGh {
    answers: Mutex<HashMap<(String, LinkKind, String), FetchOutcome>>,
    calls: Mutex<usize>,
}

impl FakeGh {
    fn set(&self, repo: &str, kind: LinkKind, r: &str, o: FetchOutcome) {
        self.answers
            .lock()
            .unwrap()
            .insert((repo.into(), kind, r.into()), o);
    }
    fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

impl GithubFetch for FakeGh {
    async fn fetch(&self, repo: &str, kind: LinkKind, reference: &str) -> FetchOutcome {
        *self.calls.lock().unwrap() += 1;
        self.answers
            .lock()
            .unwrap()
            .get(&(repo.to_string(), kind, reference.to_string()))
            .cloned()
            .unwrap_or(FetchOutcome::Unavailable("down".into()))
    }
}

fn found(id: &str, title: &str, state: Option<&str>, is_pr: bool) -> FetchOutcome {
    FetchOutcome::Found(Fetched {
        external_id: id.into(),
        title: title.into(),
        state: state.map(str::to_string),
        url: format!("https://github.com/o/r/x/{id}"),
        is_pr,
        etag: None,
    })
}

async fn setup(default_repo: Option<&str>) -> (TempDir, Store) {
    let (d, s) = store();
    project(&s, "CAT").await;
    create_task(&s, &me(), new_task("CAT", "one"))
        .await
        .unwrap();
    if let Some(r) = default_repo {
        raw(&db_path(&d))
            .execute("UPDATE projects SET default_repo = ?1", [r])
            .unwrap();
    }
    (d, s)
}

fn req(kind: LinkKind, r: &str, repo: Option<&str>) -> LinkRequest {
    LinkRequest {
        task: key("CAT-1"),
        kind,
        reference: r.into(),
        repo: repo.map(str::to_string),
    }
}

fn count(d: &TempDir, sql: &str) -> i64 {
    raw(&db_path(d)).query_row(sql, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn no_repo_and_no_default_repo_is_validation() {
    let (_d, s) = setup(None).await;
    let gh = FakeGh::default();
    let e = link_github(&s, &gh, &me(), req(LinkKind::Pr, "7", None))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Validation(m) if m.contains("default_repo")),
        "{e:?}"
    );
    assert_eq!(gh.calls(), 0);
}

#[tokio::test]
async fn default_repo_used() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    gh.set(
        "o/r",
        LinkKind::Pr,
        "7",
        found("7", "Fix login", Some("open"), true),
    );
    let r = link_github(&s, &gh, &me(), req(LinkKind::Pr, "7", None))
        .await
        .unwrap();
    assert!(r.synced);
    assert_eq!(r.reason, None);
    assert_eq!(r.link.repo, "o/r");
    assert_eq!(r.link.external_id, "7");
    assert_eq!(r.link.title.as_deref(), Some("Fix login"));
    assert_eq!(r.link.source, Source::Manual);
    assert!(r.link.synced_at.is_some());
}

#[tokio::test]
async fn not_found_creates_nothing() {
    let (d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    gh.set("o/r", LinkKind::Issue, "3", FetchOutcome::NotFound);
    let e = link_github(&s, &gh, &me(), req(LinkKind::Issue, "3", None))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "{e:?}");
    assert!(
        get_task(&s, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .links
            .is_empty()
    );
    assert_eq!(
        count(&d, "SELECT count(*) FROM events WHERE entity_type = 'link'"),
        0
    );
}

#[tokio::test]
async fn unreachable_stores_unsynced() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    let r = link_github(&s, &gh, &me(), req(LinkKind::Issue, "3", None))
        .await
        .unwrap();
    assert!(!r.synced);
    assert_eq!(r.reason.as_deref(), Some("down"));
    assert_eq!(r.link.synced_at, None);
    assert_eq!(r.link.title, None);
}

#[tokio::test]
async fn abbreviated_sha_resolved() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    gh.set(
        "o/r",
        LinkKind::Commit,
        "abcdef1",
        found(SHA, "Fix it", None, false),
    );
    gh.set(
        "o/r",
        LinkKind::Commit,
        SHA,
        found(SHA, "Fix it", None, false),
    );
    let a = link_github(&s, &gh, &me(), req(LinkKind::Commit, "ABCDEF1", None))
        .await
        .unwrap();
    assert_eq!(a.link.external_id, SHA);
    let b = link_github(&s, &gh, &me(), req(LinkKind::Commit, SHA, None))
        .await
        .unwrap();
    assert_eq!(a.link.id, b.link.id);
}

#[tokio::test]
async fn abbreviated_sha_unreachable_is_validation() {
    let (d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    let e = link_github(&s, &gh, &me(), req(LinkKind::Commit, "abcdef1", None))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Validation(m) if m.contains("full 40- or 64-character SHA")),
        "{e:?}"
    );
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 0);
}

#[tokio::test]
async fn full_sha_unreachable_stored() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    let r = link_github(
        &s,
        &gh,
        &me(),
        req(LinkKind::Commit, &SHA.to_uppercase(), None),
    )
    .await
    .unwrap();
    assert!(!r.synced);
    assert_eq!(r.link.external_id, SHA);
}

#[tokio::test]
async fn sha256_commit_links() {
    let (d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    let offline = link_github(&s, &gh, &me(), req(LinkKind::Commit, SHA256, None))
        .await
        .unwrap();
    assert!(!offline.synced);
    assert_eq!(offline.link.external_id, SHA256);
    for r in ["abcdef1", &SHA256[..40], &SHA256[..50]] {
        gh.set(
            "o/r",
            LinkKind::Commit,
            r,
            found(SHA256, "Fix it", None, false),
        );
        let l = link_github(&s, &gh, &me(), req(LinkKind::Commit, r, None))
            .await
            .unwrap();
        assert_eq!(l.link.id, offline.link.id, "{r}");
    }
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 1);
    let e = link_github(
        &s,
        &FakeGh::default(),
        &me(),
        req(LinkKind::Commit, &SHA256[..63], None),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn ambiguous_sha_is_validation() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    gh.set("o/r", LinkKind::Commit, "abcdef1", FetchOutcome::Ambiguous);
    let e = link_github(&s, &gh, &me(), req(LinkKind::Commit, "abcdef1", None))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
}

#[tokio::test]
async fn bad_refs_are_validation() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    for (kind, r) in [
        (LinkKind::Pr, "abc"),
        (LinkKind::Issue, "0"),
        (LinkKind::Commit, "abc12"),
        (LinkKind::Commit, &"a".repeat(65)),
    ] {
        let e = link_github(&s, &gh, &me(), req(kind, r, None))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Validation(_)), "{r}: {e:?}");
    }
    let e = link_github(&s, &gh, &me(), req(LinkKind::Pr, "1", Some("not-a-repo")))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Validation(_)), "{e:?}");
    assert_eq!(gh.calls(), 0);
}

#[tokio::test]
async fn issue_that_is_pr_is_validation() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    gh.set(
        "o/r",
        LinkKind::Issue,
        "9",
        found("9", "A PR", Some("open"), true),
    );
    let e = link_github(&s, &gh, &me(), req(LinkKind::Issue, "9", None))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Validation(m) if m.contains("kind pr")),
        "{e:?}"
    );
}

#[tokio::test]
async fn idempotent_one_row_one_event() {
    let (d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    gh.set(
        "o/r",
        LinkKind::Pr,
        "7",
        found("7", "Fix", Some("open"), true),
    );
    let a = link_github(&s, &gh, &me(), req(LinkKind::Pr, "7", None))
        .await
        .unwrap();
    let b = link_github(&s, &gh, &me(), req(LinkKind::Pr, "7", Some("o/r")))
        .await
        .unwrap();
    assert_eq!(a.link.id, b.link.id);
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 1);
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'create'"
        ),
        1
    );
}

#[tokio::test]
async fn manual_over_dismissed_auto_becomes_manual() {
    let (d, s) = setup(Some("o/r")).await;
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id, source, dismissed_at)
             VALUES (1, 'pr', 'o/r', '7', 'branch', '2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    let gh = FakeGh::default();
    gh.set(
        "o/r",
        LinkKind::Pr,
        "7",
        found("7", "Fix", Some("open"), true),
    );
    let r = link_github(&s, &gh, &me(), req(LinkKind::Pr, "7", None))
        .await
        .unwrap();
    assert_eq!(r.link.source, Source::Manual);
    assert_eq!(
        get_task(&s, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .links
            .len(),
        1
    );
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 1);
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE entity_type = 'link' AND action = 'update'"
        ),
        1
    );
}

#[tokio::test]
async fn remove_manual_deletes_remove_auto_dismisses() {
    let (d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    let manual = link_github(&s, &gh, &me(), req(LinkKind::Issue, "3", None))
        .await
        .unwrap();
    raw(&db_path(&d))
        .execute(
            "INSERT INTO links (task_id, kind, repo, external_id, source) VALUES (1, 'pr', 'o/r', '8', 'pr_body')",
            [],
        )
        .unwrap();
    let auto_id = count(&d, "SELECT id FROM links WHERE source = 'pr_body'");
    remove_link(&s, &me(), manual.link.id).await.unwrap();
    remove_link(&s, &me(), auto_id).await.unwrap();
    assert!(
        get_task(&s, &key("CAT-1"), 0, None)
            .await
            .unwrap()
            .links
            .is_empty()
    );
    assert_eq!(count(&d, "SELECT count(*) FROM links"), 1);
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM links WHERE dismissed_at IS NOT NULL"
        ),
        1
    );
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE action = 'delete' AND entity_type = 'link'"
        ),
        1
    );
    assert_eq!(
        count(
            &d,
            "SELECT count(*) FROM events WHERE action = 'dismiss' AND entity_type = 'link'"
        ),
        1
    );
    assert!(matches!(
        remove_link(&s, &me(), 999).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn link_does_not_change_task() {
    let (_d, s) = setup(Some("o/r")).await;
    let before = get_task(&s, &key("CAT-1"), 0, None).await.unwrap().task;
    let gh = FakeGh::default();
    gh.set(
        "o/r",
        LinkKind::Pr,
        "7",
        found("7", "Fix", Some("merged"), true),
    );
    link_github(&s, &gh, &me(), req(LinkKind::Pr, "7", None))
        .await
        .unwrap();
    let after = get_task(&s, &key("CAT-1"), 0, None).await.unwrap();
    assert_eq!(after.task.revision, before.revision);
    assert_eq!(after.task.status, before.status);
    assert_eq!(after.links[0].state.as_deref(), Some("merged"));
}

#[tokio::test]
async fn unknown_task_is_not_found() {
    let (_d, s) = setup(Some("o/r")).await;
    let gh = FakeGh::default();
    let mut r = req(LinkKind::Pr, "7", None);
    r.task = key("CAT-9");
    assert!(matches!(
        link_github(&s, &gh, &me(), r).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn repo_names_stored_lowercase() {
    use catnap::core::projects::{NewProject, create_project};
    use catnap::core::sync::repos_to_poll;
    let (_d, s) = common::store();
    let p = create_project(
        &s,
        &common::me(),
        NewProject {
            key: "ACM".into(),
            name: "Acme".into(),
            description: None,
            default_repo: Some("Acme/App".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(p.default_repo.as_deref(), Some("acme/app"));
    create_task(&s, &common::me(), common::new_task("ACM", "t"))
        .await
        .unwrap();
    let req = LinkRequest {
        task: common::key("ACM-1"),
        kind: LinkKind::Pr,
        reference: "12".into(),
        repo: Some("ACME/app".into()),
    };
    let gh = FakeGh::default();
    gh.set(
        "acme/app",
        LinkKind::Pr,
        "12",
        found("12", "PR", Some("open"), true),
    );
    let out = link_github(&s, &gh, &common::me(), req).await.unwrap();
    assert_eq!(out.link.repo, "acme/app");
    assert_eq!(
        repos_to_poll(&s, None).await.unwrap(),
        vec!["acme/app".to_string()]
    );
}
