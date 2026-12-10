use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;

use super::client::{DocsClient, RemoteDoc};
use super::local::local_path;
use super::state::{self, State, sha256_hex};
use super::{Report, blocking};

const EDITED: &str = "edited locally; push it or pass --force";

pub async fn pull(
    c: &DocsClient,
    project: &str,
    dir: &Path,
    force: bool,
) -> anyhow::Result<Report> {
    tokio::fs::create_dir_all(dir).await?;
    let (d, p) = (dir.to_path_buf(), project.to_string());
    let mut st = blocking(move || state::load(&d, &p)).await?;
    let mut report = Report::default();
    let docs = c.list(project).await?;
    let clashes = case_clashes(&docs);
    for doc in &docs {
        if let Some(other) = clashes.get(doc.path.as_str()) {
            report.skipped.push((
                doc.path.clone(),
                format!("differs from {other} only by letter case; macOS cannot hold both files"),
            ));
            continue;
        }
        if let Err(e) = pull_one(c, project, dir, force, doc, &mut st, &mut report).await {
            report.skipped.push((doc.path.clone(), format!("{e:#}")));
        }
    }
    let d = dir.to_path_buf();
    blocking(move || state::save(&d, &st)).await?;
    Ok(report)
}

// The server only rejects ASCII case clashes, but case-insensitive filesystems fold all of Unicode.
fn case_clashes(docs: &[RemoteDoc]) -> HashMap<&str, &str> {
    let mut first: HashMap<String, &str> = HashMap::new();
    let mut out = HashMap::new();
    for d in docs {
        match first.entry(d.path.to_lowercase()) {
            Entry::Vacant(v) => {
                v.insert(&d.path);
            }
            Entry::Occupied(o) => {
                out.insert(d.path.as_str(), *o.get());
                out.entry(*o.get()).or_insert(d.path.as_str());
            }
        }
    }
    out
}

async fn pull_one(
    c: &DocsClient,
    project: &str,
    dir: &Path,
    force: bool,
    doc: &RemoteDoc,
    st: &mut State,
    report: &mut Report,
) -> anyhow::Result<()> {
    let file = local_path(dir, &doc.path)?;
    let local = match tokio::fs::read(&file).await {
        Ok(b) => Some(sha256_hex(&b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let entry = st.files.get(&doc.path);
    let matches_entry = matches!((&local, entry), (Some(h), Some(e)) if *h == e.sha256);
    if matches_entry && entry.is_some_and(|e| e.revision == doc.revision) {
        report.unchanged.push(doc.path.clone());
        return Ok(());
    }
    // A file never pulled before is only "edited" if it differs from the server copy.
    let known_edit = local.is_some() && entry.is_some() && !matches_entry;
    if known_edit && !force {
        report.skipped.push((doc.path.clone(), EDITED.into()));
        return Ok(());
    }
    let (content, revision) = c.read(project, &doc.path).await?;
    let hash = sha256_hex(content.as_bytes());
    let record = state::Entry {
        revision,
        sha256: hash.clone(),
    };
    if local.as_ref() == Some(&hash) {
        st.files.insert(doc.path.clone(), record);
        report.unchanged.push(doc.path.clone());
        return Ok(());
    }
    if local.is_some() && entry.is_none() && !force {
        report.skipped.push((doc.path.clone(), EDITED.into()));
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&file, content.as_bytes()).await?;
    st.files.insert(doc.path.clone(), record);
    report.written.push(doc.path.clone());
    Ok(())
}
