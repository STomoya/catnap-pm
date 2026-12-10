use std::path::Path;

use anyhow::bail;

use super::client::{DocsClient, ToolError};
use super::local::{LocalFile, scan};
use super::state::{self, Entry, State, sha256_hex};
use super::{Report, blocking};
use crate::core::documents::normalize_path;
use crate::core::types::ProjectKey;

// The schema's per-version ceiling; the server may be configured lower and will say so.
const MAX_BYTES: usize = 512 * 1024;

pub async fn push(
    c: &DocsClient,
    project: &str,
    dir: &Path,
    force: bool,
) -> anyhow::Result<Report> {
    ProjectKey::parse(project)?;
    let (d, p) = (dir.to_path_buf(), project.to_string());
    let (mut st, files) = blocking(move || Ok((state::load(&d, &p)?, scan(&d)?))).await?;
    let mut report = Report::default();
    let mut stop = None;
    for f in files {
        match push_one(c, project, force, f, &mut st, &mut report).await {
            Ok(()) => {}
            Err(e) => {
                stop = Some(e);
                break;
            }
        }
    }
    // Saving an untouched state would bind a fresh directory to a mistyped project.
    if !report.written.is_empty() {
        let d = dir.to_path_buf();
        blocking(move || state::save(&d, &st)).await?;
    }
    match stop {
        Some(e) => Err(e),
        None => Ok(report),
    }
}

fn check(f: &LocalFile) -> Result<&str, String> {
    if f.bad_name {
        return Err("file name is not valid UTF-8".into());
    }
    normalize_path(&f.path).map_err(|e| e.to_string())?;
    if f.bytes.len() > MAX_BYTES {
        return Err("larger than 512 KiB; split it into several documents".into());
    }
    let text = std::str::from_utf8(&f.bytes).map_err(|_| "not UTF-8 text".to_string())?;
    if text.contains('\0') {
        return Err("contains a NUL byte".into());
    }
    Ok(text)
}

// Err only for failures that end the whole command; per-file problems go into the report.
async fn push_one(
    c: &DocsClient,
    project: &str,
    force: bool,
    f: LocalFile,
    st: &mut State,
    report: &mut Report,
) -> anyhow::Result<()> {
    let text = match check(&f) {
        Ok(t) => t,
        Err(why) => {
            report.skipped.push((f.path.clone(), why));
            return Ok(());
        }
    };
    let hash = sha256_hex(&f.bytes);
    let expected = st.files.get(&f.path).map(|e| e.revision);
    if st.files.get(&f.path).is_some_and(|e| e.sha256 == hash) {
        report.unchanged.push(f.path.clone());
        return Ok(());
    }
    let mut result = c.write(project, &f.path, text, expected).await?;
    if let Err(ToolError::Conflict { .. }) = result
        && force
    {
        let (_, current) = c.read(project, &f.path).await?;
        result = c.write(project, &f.path, text, Some(current)).await?;
    }
    match result {
        Ok(revision) => {
            st.files.insert(
                f.path.clone(),
                Entry {
                    revision,
                    sha256: hash,
                },
            );
            report.written.push(f.path);
        }
        Err(ToolError::Conflict {
            current_revision, ..
        }) => report.skipped.push((
            f.path,
            format!(
                "changed on the server (now revision {current_revision}); pull first or pass --force"
            ),
        )),
        Err(ToolError::Rejected { message, .. }) => report.skipped.push((f.path, message)),
        Err(ToolError::Stop { code, message }) => bail!("server stopped the push ({code}): {message}"),
    }
    Ok(())
}
