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
