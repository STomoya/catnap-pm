use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use unicode_normalization::UnicodeNormalization;

use super::state::STATE_FILE;

// Documents may be dotfiles, so only VCS metadata and Finder litter are left out.
const IGNORED: &[&str] = &[".git", ".hg", ".svn", ".DS_Store"];

// The schema's per-version ceiling; the server may be configured lower and will say so.
pub const MAX_BYTES: usize = 512 * 1024;

pub struct LocalFile {
    // NFC, `/`-separated, relative to the sync directory.
    pub path: String,
    pub bytes: Vec<u8>,
    // The name on disk is not UTF-8, so `path` is lossy and must not be uploaded.
    pub bad_name: bool,
    // Over `MAX_BYTES`: left unread, so a wrong `--dir` full of build output cannot fill memory.
    pub too_large: bool,
}

pub fn local_path(dir: &Path, doc_path: &str) -> anyhow::Result<PathBuf> {
    if doc_path.is_empty()
        || doc_path
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
    {
        bail!("refusing document path {doc_path:?}: it would leave the directory");
    }
    let rel = Path::new(doc_path);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        bail!("refusing document path {doc_path:?}: it would leave the directory");
    }
    Ok(dir.join(rel))
}

pub fn scan(dir: &Path) -> anyhow::Result<Vec<LocalFile>> {
    let mut out = Vec::new();
    walk(dir, "", false, &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn walk(
    dir: &Path,
    prefix: &str,
    bad_parent: bool,
    out: &mut Vec<LocalFile>,
) -> anyhow::Result<()> {
    let entries = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let raw = entry.file_name();
        let lossy = raw.to_string_lossy();
        if IGNORED.contains(&lossy.as_ref()) || (prefix.is_empty() && lossy.starts_with(STATE_FILE))
        {
            continue;
        }
        let name: String = lossy.nfc().collect();
        let path = format!("{prefix}{name}");
        let bad_name = bad_parent || raw.to_str().is_none();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), &format!("{path}/"), bad_name, out)?;
        } else if kind.is_file() {
            let too_large = entry.metadata()?.len() > MAX_BYTES as u64;
            let bytes = if too_large {
                Vec::new()
            } else {
                std::fs::read(entry.path())
                    .with_context(|| format!("reading {}", entry.path().display()))?
            };
            out.push(LocalFile {
                path,
                bytes,
                bad_name,
                too_large,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_path_joins_subdirs() {
        let d = Path::new("/base");
        assert_eq!(
            local_path(d, "spec/a.md").unwrap(),
            d.join("spec").join("a.md")
        );
    }

    #[test]
    fn pull_refuses_escaping_path() {
        let d = Path::new("/base");
        for p in ["../x", "/etc/x", "a//b", "a/./b", ""] {
            assert!(local_path(d, p).is_err(), "{p}");
        }
    }

    #[test]
    fn scan_skips_dotfiles_and_state() {
        let d = tempfile::TempDir::new().unwrap();
        let w = |p: &str| {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        };
        for p in ["a.md", "spec/b.md", ".git/config", ".catnap-docs.json"] {
            w(p);
        }
        let paths: Vec<String> = scan(d.path())
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(paths, ["a.md", "spec/b.md"]);
    }

    // macOS filesystems refuse non-UTF-8 names, so this can only run on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn bad_directory_name_marks_files_inside() {
        use std::os::unix::ffi::OsStrExt;
        let d = tempfile::TempDir::new().unwrap();
        let sub = d.path().join(std::ffi::OsStr::from_bytes(b"dir_\xff"));
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("note.md"), "x").unwrap();
        let files = scan(d.path()).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].bad_name, "{}", files[0].path);
    }

    #[test]
    fn oversized_file_is_flagged_without_reading_it() {
        let d = tempfile::TempDir::new().unwrap();
        let f = std::fs::File::create(d.path().join("big.bin")).unwrap();
        f.set_len(MAX_BYTES as u64 + 1).unwrap();
        std::fs::write(d.path().join("ok.md"), vec![b'a'; MAX_BYTES]).unwrap();
        let files = scan(d.path()).unwrap();
        assert_eq!(files[0].path, "big.bin");
        assert!(files[0].too_large);
        assert!(files[0].bytes.is_empty());
        assert!(!files[1].too_large);
        assert_eq!(files[1].bytes.len(), MAX_BYTES);
    }

    #[test]
    fn scan_normalizes_nfd() {
        let d = tempfile::TempDir::new().unwrap();
        std::fs::write(d.path().join("cafe\u{301}.md"), "x").unwrap();
        let files = scan(d.path()).unwrap();
        assert_eq!(files[0].path, "caf\u{e9}.md");
        assert_eq!(files[0].bytes, b"x");
        assert!(!files[0].bad_name);
    }
}
