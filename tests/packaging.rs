use std::fs;

#[test]
fn systemd_unit_hardening() {
    let unit = fs::read_to_string("packaging/systemd/catnap.service").unwrap();
    let lines: Vec<&str> = unit.lines().map(str::trim).collect();
    for want in [
        "User=catnap",
        "StateDirectory=catnap",
        "StateDirectoryMode=0700",
        "ProtectSystem=strict",
        "NoNewPrivileges=yes",
        "ExecStart=/usr/local/bin/catnap serve",
    ] {
        assert!(lines.contains(&want), "unit lacks {want}");
    }
    assert!(!unit.contains("DynamicUser"));
}

#[test]
fn compose_never_publishes_all_interfaces() {
    let compose = fs::read_to_string("compose.yaml").unwrap();
    for l in compose.lines().map(str::trim) {
        let Some(port) = l.strip_prefix("- ") else {
            continue;
        };
        let port = port.trim_matches('"');
        let parts: Vec<&str> = port.split(':').collect();
        let all_digits = parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        assert!(!(parts.len() == 2 && all_digits), "bare port mapping: {l}");
        assert!(!port.starts_with("0.0.0.0:"), "all-interfaces mapping: {l}");
    }
}

fn compose() -> String {
    fs::read_to_string("compose.yaml").unwrap()
}

#[test]
fn compose_allows_loopback_hosts() {
    let c = compose();
    let line = c
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("CATNAP_ALLOWED_HOSTS:"))
        .expect("compose sets CATNAP_ALLOWED_HOSTS");
    for h in ["localhost", "127.0.0.1"] {
        assert!(line.contains(h), "allowed hosts lack {h}: {line}");
    }
}

#[test]
fn compose_replica_volume_owned_by_litestream_user() {
    let c = compose();
    assert!(c.contains("chown 10001:10001 /replica"), "no replica chown");
    assert!(c.contains("condition: service_completed_successfully"));
}

fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

// The .dockerignore is an allowlist; a file embedded at compile time but not listed breaks `make docker`.
#[test]
fn dockerignore_allows_every_build_input() {
    let ignore = fs::read_to_string(".dockerignore").unwrap();
    let allowed = |top: &str| {
        ignore
            .lines()
            .any(|l| l == format!("!{top}") || l == format!("!{top}/"))
    };
    let mut tops = vec![
        "Cargo.toml".to_string(),
        "Cargo.lock".into(),
        "src".into(),
        "templates".into(),
        "LICENSE".into(),
        "THIRD_PARTY.md".into(),
    ];
    let root = std::env::current_dir().unwrap();
    let mut files = Vec::new();
    rs_files(std::path::Path::new("src"), &mut files);
    for f in files {
        let text = fs::read_to_string(&f).unwrap();
        for (i, _) in text.match_indices("include_") {
            let rest = &text[i..];
            let Some(open) = rest.find("!(\"") else {
                continue;
            };
            if !(rest.starts_with("include_str!") || rest.starts_with("include_bytes!")) {
                continue;
            }
            let path = &rest[open + 3..];
            let path = &path[..path.find('"').unwrap()];
            let abs = std::path::absolute(root.join(f.parent().unwrap()).join(path)).unwrap();
            let mut norm = std::path::PathBuf::new();
            for c in abs.components() {
                match c {
                    std::path::Component::ParentDir => {
                        norm.pop();
                    }
                    c => norm.push(c),
                }
            }
            let rel = norm.strip_prefix(&root).unwrap();
            tops.push(
                rel.components()
                    .next()
                    .unwrap()
                    .as_os_str()
                    .to_str()
                    .unwrap()
                    .to_string(),
            );
        }
    }
    for top in tops {
        assert!(allowed(&top), ".dockerignore does not allow {top}");
    }
}
