use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const VENDOR: &str = "src/web/static/vendor";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn notices() -> String {
    fs::read_to_string("THIRD_PARTY.md").unwrap()
}

fn crate_section(doc: &str) -> &str {
    let start = doc
        .find("<!-- crates:begin -->")
        .expect("crates:begin marker");
    let end = doc.find("<!-- crates:end -->").expect("crates:end marker");
    &doc[start..end]
}

#[test]
fn vendored_files_have_entries() {
    let versions = fs::read_to_string(format!("{VENDOR}/VERSIONS")).unwrap();
    let doc = notices();
    let mut all = Vec::new();
    files(Path::new(VENDOR), &mut all);
    for p in all {
        let rel = p
            .strip_prefix(VENDOR)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        if rel == "VERSIONS" {
            continue;
        }
        let line = format!("{}  {rel}", sha256_hex(&fs::read(&p).unwrap()));
        assert!(
            versions.lines().any(|l| l == line),
            "{rel}: no matching SHA-256 line in VERSIONS"
        );
        let dir = format!("{VENDOR}/{}/", rel.split('/').next().unwrap());
        assert!(
            doc.contains(&dir),
            "{rel}: THIRD_PARTY.md has no entry for {dir}"
        );
    }
}

#[test]
fn crate_notices_match_lockfile() {
    let stamp = format!(
        "Cargo.lock SHA-256: {}",
        sha256_hex(&fs::read("Cargo.lock").unwrap())
    );
    assert!(
        crate_section(&notices()).contains(&stamp),
        "THIRD_PARTY.md is stale: run make licenses (needs cargo-about)"
    );
}

#[test]
fn crate_section_lists_direct_deps() {
    let doc = notices();
    let section = crate_section(&doc);
    for name in ["axum", "rusqlite", "rustls", "tokio"] {
        assert!(section.contains(name), "crate section lacks {name}");
    }
}
