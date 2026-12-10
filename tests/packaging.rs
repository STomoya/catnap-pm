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
