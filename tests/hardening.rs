mod common;

use std::fs;
use std::path::Path;

use catnap::core::store::Store;
use catnap::core::tasks::{create_task, get_task};
use catnap::core::types::TaskKey;
use common::web::*;
use common::{me, new_task, opts, project, store};

fn templates(dir: &Path, out: &mut Vec<(String, String)>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            templates(&p, out);
        } else {
            out.push((p.display().to_string(), fs::read_to_string(&p).unwrap()));
        }
    }
}

#[test]
fn templates_have_no_inline_script_or_style() {
    let mut all = Vec::new();
    templates(Path::new("templates"), &mut all);
    for (name, text) in all {
        for (i, tag) in text.match_indices("<script") {
            let end = text[i..].find('>').map_or(text.len(), |e| i + e);
            assert!(text[i..end].contains("src="), "{name}: inline {tag}");
        }
        assert!(!text.contains("<style"), "{name}: <style> element");
        for bad in [
            " style=",
            "hx-on",
            "js:",
            " onclick=",
            " onload=",
            " onsubmit=",
            " onchange=",
            " oninput=",
        ] {
            assert!(!text.contains(bad), "{name}: contains {bad:?}");
        }
    }
}

#[tokio::test]
async fn csp_header_on_html() {
    let a = app().await;
    let res = get(&a, "/login").await;
    assert_eq!(
        header(&res, "content-security-policy"),
        "default-src 'self'; script-src 'self'; style-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'"
    );
    assert_eq!(header(&res, "referrer-policy"), "same-origin");
}

#[tokio::test]
async fn backup_restores() {
    let (d, s) = store();
    project(&s, "CAT").await;
    let t = create_task(&s, &me(), new_task("CAT", "survives restore"))
        .await
        .unwrap();
    let backup = d.path().join("backup.db");
    s.backup_to(&backup).await.unwrap();

    let restored_dir = tempfile::TempDir::new().unwrap();
    let restored_db = restored_dir.path().join("catnap.db");
    fs::copy(&backup, &restored_db).unwrap();
    let r = Store::open(&restored_db, opts()).unwrap();
    let got = get_task(&r, &TaskKey::parse(&t.key).unwrap(), 0, None)
        .await
        .unwrap();
    assert_eq!(got.task.title, "survives restore");
    assert_eq!(got.task.revision, t.revision);
}
