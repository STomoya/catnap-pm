use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const STATE_FILE: &str = ".catnap-docs.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub revision: i64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub project: String,
    pub files: BTreeMap<String, Entry>,
}

pub fn load(dir: &Path, project: &str) -> anyhow::Result<State> {
    let path = dir.join(STATE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(State {
                project: project.to_string(),
                files: BTreeMap::new(),
            });
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let s: State =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if s.project != project {
        bail!(
            "{} belongs to project {}, not {project}; use another directory",
            path.display(),
            s.project
        );
    }
    Ok(s)
}

pub fn save(dir: &Path, s: &State) -> anyhow::Result<()> {
    let path = dir.join(STATE_FILE);
    let tmp = dir.join(format!("{STATE_FILE}.tmp"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    f.write_all(serde_json::to_string_pretty(s)?.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut files = BTreeMap::new();
        files.insert(
            "spec/a.md".to_string(),
            Entry {
                revision: 3,
                sha256: sha256_hex(b"x"),
            },
        );
        State {
            project: "CAT".into(),
            files,
        }
    }

    #[test]
    fn state_roundtrip() {
        let d = tempfile::TempDir::new().unwrap();
        save(d.path(), &state()).unwrap();
        assert_eq!(load(d.path(), "CAT").unwrap(), state());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(d.path().join(STATE_FILE)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn state_wrong_project_errors() {
        let d = tempfile::TempDir::new().unwrap();
        save(d.path(), &state()).unwrap();
        let e = load(d.path(), "DOG").unwrap_err().to_string();
        assert!(e.contains("CAT") && e.contains("DOG"), "{e}");
    }

    #[test]
    fn state_missing_is_empty() {
        let d = tempfile::TempDir::new().unwrap();
        let s = load(d.path(), "CAT").unwrap();
        assert_eq!(s.project, "CAT");
        assert!(s.files.is_empty());
    }

    #[test]
    fn sha256_known_value() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
