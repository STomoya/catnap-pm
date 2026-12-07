use std::os::unix::fs::MetadataExt;
use std::path::Path;

// Another user (typically root) can leave WAL/SHM files the server cannot open (spec section 4).
pub fn check(db_path: &Path) -> anyhow::Result<()> {
    let Some(target) = existing_target(db_path) else {
        return Ok(());
    };
    let file_uid = std::fs::metadata(target)?.uid();
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let euid = rustix::process::geteuid().as_raw();
    check_uid(file_uid, euid, user_name(&passwd, file_uid)).map_err(|msg| anyhow::anyhow!(msg))
}

// The database, or the directory it would be created in.
fn existing_target(db_path: &Path) -> Option<&Path> {
    if db_path.exists() {
        return Some(db_path);
    }
    db_path.parent().filter(|d| d.exists())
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
    fn missing_path_checks_parent_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        assert!(check(&dir.path().join("catnap.db")).is_ok());
        assert!(check(&dir.path().join("nope/catnap.db")).is_ok());
    }
}
