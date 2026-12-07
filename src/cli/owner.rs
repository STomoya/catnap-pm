use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::Context;

// Another user (typically root) can leave WAL/SHM files the server cannot open (spec section 4).
pub fn check(db_path: &Path) -> anyhow::Result<()> {
    let file_uid = std::fs::metadata(db_path)
        .with_context(|| format!("reading {}", db_path.display()))?
        .uid();
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let euid = rustix::process::geteuid().as_raw();
    check_uid(file_uid, euid, user_name(&passwd, file_uid)).map_err(|msg| anyhow::anyhow!(msg))
}

fn check_uid(file_uid: u32, euid: u32, name: Option<String>) -> Result<(), String> {
    if file_uid == euid {
        return Ok(());
    }
    let (who, sudo_user) = match name {
        Some(n) => (format!("uid {file_uid} ({n})"), n),
        None => (format!("uid {file_uid}"), format!("'#{file_uid}'")),
    };
    Err(format!(
        "the database is owned by {who}, but this command runs as uid {euid}; run it as the owner, e.g. sudo -u {sudo_user} catnap ..."
    ))
}

fn user_name(passwd: &str, uid: u32) -> Option<String> {
    passwd.lines().find_map(|line| {
        let mut f = line.split(':');
        let name = f.next()?;
        let uid_field = f.nth(1)?;
        (uid_field.parse::<u32>().ok()? == uid).then(|| name.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_uid_ok() {
        assert!(check_uid(1000, 1000, None).is_ok());
    }

    #[test]
    fn mismatch_names_owner() {
        let e = check_uid(998, 0, Some("catnap".into())).unwrap_err();
        assert!(e.contains("uid 998 (catnap)"), "{e}");
        assert!(e.contains("sudo -u catnap"), "{e}");
    }

    #[test]
    fn mismatch_without_name_uses_uid() {
        let e = check_uid(998, 0, None).unwrap_err();
        assert!(e.contains("uid 998") && e.contains("sudo -u '#998'"), "{e}");
    }

    #[test]
    fn passwd_lookup() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\ncatnap:x:998:998::/var/lib/catnap:/usr/sbin/nologin\n";
        assert_eq!(user_name(passwd, 998).as_deref(), Some("catnap"));
        assert_eq!(user_name(passwd, 5), None);
    }

    #[test]
    fn own_file_passes_and_missing_file_errors() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("catnap.db");
        assert!(check(&db).is_err());
        std::fs::write(&db, b"").unwrap();
        assert!(check(&db).is_ok());
    }
}
