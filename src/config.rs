use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;

// Schema ceilings from `migrations/0001_init.sql`; raising them needs a migration.
const DOC_VERSION_CEILING: u64 = 524_288;
const NOTE_VERSION_CEILING: u64 = 262_144;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub auth: Auth,
    pub github: Github,
    pub documents: Documents,
    pub notes: Notes,
    pub limits: Limits,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub bind: String,
    pub data_dir: PathBuf,
    pub timezone: String,
    pub public_url: Option<String>,
    pub allowed_hosts: Vec<String>,
    pub max_body_bytes: u64,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8787".into(),
            data_dir: PathBuf::new(),
            timezone: "system".into(),
            public_url: None,
            allowed_hosts: Vec::new(),
            max_body_bytes: 2_097_152,
            tls_cert: None,
            tls_key: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Auth {
    pub password_hash: Option<String>,
    pub login_failures_per_minute: u32,
    pub token_failures_per_minute: u32,
}

impl Default for Auth {
    fn default() -> Self {
        Self {
            password_hash: None,
            login_failures_per_minute: 10,
            token_failures_per_minute: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Github {
    pub token_env: String,
    pub poll_interval_minutes: u32,
    pub auto_start_on_pr_open: bool,
    pub auto_complete_on_merge: bool,
}

impl Default for Github {
    fn default() -> Self {
        Self {
            token_env: "CATNAP_GITHUB_TOKEN".into(),
            poll_interval_minutes: 5,
            auto_start_on_pr_open: false,
            auto_complete_on_merge: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Documents {
    pub max_bytes: u64,
    pub max_total_bytes: u64,
    pub max_project_bytes: u64,
    pub max_per_project: u32,
    pub keep_versions: u32,
}

impl Default for Documents {
    fn default() -> Self {
        Self {
            max_bytes: 524_288,
            max_total_bytes: 2_097_152,
            max_project_bytes: 20_971_520,
            max_per_project: 500,
            keep_versions: 20,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notes {
    pub max_bytes: u64,
    pub max_total_bytes: u64,
    pub max_store_bytes: u64,
    pub max_notes: u32,
    pub keep_versions: u32,
    pub secret_warning: bool,
}

impl Default for Notes {
    fn default() -> Self {
        Self {
            max_bytes: 262_144,
            max_total_bytes: 1_048_576,
            max_store_bytes: 67_108_864,
            max_notes: 5000,
            keep_versions: 20,
            secret_warning: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub writes_per_minute: u32,
    pub calls_per_minute: u32,
    pub identical_call_limit: u32,
    pub identical_error_limit: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            writes_per_minute: 60,
            calls_per_minute: 240,
            identical_call_limit: 5,
            identical_error_limit: 5,
        }
    }
}

impl Config {
    pub fn db_path(&self) -> PathBuf {
        self.server.data_dir.join("catnap.db")
    }
}

pub fn load(
    path: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
    allow_any_interface: bool,
) -> anyhow::Result<Config> {
    let path = path
        .map(Path::to_path_buf)
        .or_else(|| env("CATNAP_CONFIG").map(PathBuf::from));
    let mut cfg = match path {
        Some(p) => {
            let text = std::fs::read_to_string(&p)
                .with_context(|| format!("reading config {}", p.display()))?;
            toml::from_str(&text).with_context(|| format!("parsing config {}", p.display()))?
        }
        None => Config::default(),
    };
    apply_env(&mut cfg, env)?;
    if cfg.server.data_dir.as_os_str().is_empty() {
        cfg.server.data_dir = default_data_dir(env);
    }
    let allow_any =
        allow_any_interface || env("CATNAP_ALLOW_ANY_INTERFACE").as_deref() == Some("1");
    validate(&mut cfg, allow_any)?;
    Ok(cfg)
}

fn apply_env(cfg: &mut Config, env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<()> {
    let s = &mut cfg.server;
    if let Some(v) = env("CATNAP_BIND") {
        s.bind = v;
    }
    if let Some(v) = env("CATNAP_DATA_DIR") {
        s.data_dir = v.into();
    }
    if let Some(v) = env("CATNAP_TIMEZONE") {
        s.timezone = v;
    }
    if let Some(v) = env("CATNAP_PUBLIC_URL") {
        s.public_url = Some(v);
    }
    if let Some(v) = env("CATNAP_ALLOWED_HOSTS") {
        s.allowed_hosts = v
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(String::from)
            .collect();
    }
    if let Some(v) = env("CATNAP_PASSWORD_HASH") {
        cfg.auth.password_hash = Some(v);
    }
    if let Some(p) = env("CATNAP_PASSWORD_HASH_FILE") {
        let v = std::fs::read_to_string(&p).with_context(|| format!("reading {p}"))?;
        cfg.auth.password_hash = Some(v.trim_end_matches(['\n', '\r']).to_string());
    }
    Ok(())
}

fn default_data_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if cfg!(target_os = "macos") {
        let home = env("HOME").unwrap_or_default();
        PathBuf::from(home).join("Library/Application Support/catnap")
    } else {
        PathBuf::from("/var/lib/catnap")
    }
}

fn validate(cfg: &mut Config, allow_any_interface: bool) -> anyhow::Result<()> {
    let addr: SocketAddr = cfg.server.bind.parse().with_context(|| {
        format!(
            "bind must be an IP address and port, got {:?}",
            cfg.server.bind
        )
    })?;
    if addr.ip().is_unspecified() && !allow_any_interface {
        bail!(
            "refusing to bind {addr} (all interfaces); bind the VPN or loopback address, or pass --allow-any-interface"
        );
    }
    if cfg.server.tls_cert.is_some() != cfg.server.tls_key.is_some() {
        bail!("set both tls_cert and tls_key in [server] to serve HTTPS, or neither");
    }
    if cfg.server.timezone != "system" && jiff::tz::TimeZone::get(&cfg.server.timezone).is_err() {
        bail!(
            "unknown time zone {:?}; use an IANA name such as Asia/Tokyo, or \"system\"",
            cfg.server.timezone
        );
    }
    check_limits(
        "documents",
        cfg.documents.max_bytes,
        cfg.documents.max_total_bytes,
        DOC_VERSION_CEILING,
    )?;
    check_limits(
        "notes",
        cfg.notes.max_bytes,
        cfg.notes.max_total_bytes,
        NOTE_VERSION_CEILING,
    )?;
    if cfg.server.allowed_hosts.is_empty() {
        cfg.server.allowed_hosts = default_allowed_hosts(&addr, cfg.server.public_url.as_deref());
    }
    Ok(())
}

fn check_limits(
    section: &str,
    per_version: u64,
    per_item: u64,
    ceiling: u64,
) -> anyhow::Result<()> {
    if per_version > ceiling {
        bail!("[{section}] max_bytes {per_version} exceeds the schema ceiling {ceiling}");
    }
    if per_item < per_version {
        bail!("[{section}] max_total_bytes {per_item} is smaller than max_bytes {per_version}");
    }
    if per_item < per_version * 2 {
        tracing::warn!(
            "[{section}] max_total_bytes is under twice max_bytes, so almost no history is kept"
        );
    }
    Ok(())
}

fn default_allowed_hosts(bind: &SocketAddr, public_url: Option<&str>) -> Vec<String> {
    let bind_host = match bind {
        SocketAddr::V4(a) => a.ip().to_string(),
        SocketAddr::V6(a) => format!("[{}]", a.ip()),
    };
    let mut hosts = vec![bind_host, "localhost".to_string()];
    if let Some(h) = public_url.and_then(url_host) {
        hosts.push(h);
    }
    hosts.dedup();
    hosts
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if authority.starts_with('[') {
        authority.split_inclusive(']').next()?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone())
    }

    fn file(contents: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(contents.as_bytes()).unwrap();
        f
    }

    #[test]
    fn defaults_match_spec() {
        let c = load(None, &no_env, false).unwrap();
        assert_eq!(c.server.bind, "127.0.0.1:8787");
        assert_eq!(c.server.timezone, "system");
        assert_eq!(c.server.max_body_bytes, 2_097_152);
        assert_eq!(c.auth.login_failures_per_minute, 10);
        assert_eq!(c.github.poll_interval_minutes, 5);
        assert_eq!(c.documents.max_bytes, 524_288);
        assert_eq!(c.documents.max_project_bytes, 20_971_520);
        assert_eq!(c.notes.max_store_bytes, 67_108_864);
        assert_eq!(c.notes.max_notes, 5000);
        assert!(c.notes.secret_warning);
        assert_eq!(c.limits.writes_per_minute, 60);
        assert_eq!(c.limits.calls_per_minute, 240);
        assert_eq!(c.db_path().file_name().unwrap(), "catnap.db");
    }

    #[test]
    fn refuses_any_interface_v4_and_v6() {
        for b in ["0.0.0.0:8787", "[::]:8787"] {
            let env = env_from(&[("CATNAP_BIND", b)]);
            assert!(load(None, &env, false).is_err(), "{b} accepted");
            assert!(load(None, &env, true).is_ok(), "{b} refused with flag");
        }
    }

    #[test]
    fn allow_any_interface_env() {
        let env = env_from(&[
            ("CATNAP_BIND", "0.0.0.0:8787"),
            ("CATNAP_ALLOW_ANY_INTERFACE", "1"),
        ]);
        assert!(load(None, &env, false).is_ok());
    }

    #[test]
    fn tls_requires_both_files() {
        for (k, v) in [("tls_cert", "/c.pem"), ("tls_key", "/k.pem")] {
            let f = file(&format!("[server]\n{k} = \"{v}\"\n"));
            let e = load(Some(f.path()), &env_from(&[]), false)
                .unwrap_err()
                .to_string();
            assert!(e.contains("tls_cert and tls_key"), "{e}");
        }
    }

    #[test]
    fn invalid_bind_rejected() {
        let env = env_from(&[("CATNAP_BIND", "localhost")]);
        assert!(load(None, &env, false).is_err());
    }

    #[test]
    fn doc_per_version_above_schema_ceiling_rejected() {
        let f = file("[documents]\nmax_bytes = 524289\n");
        assert!(load(Some(f.path()), &no_env, false).is_err());
        let f = file("[notes]\nmax_bytes = 262145\n");
        assert!(load(Some(f.path()), &no_env, false).is_err());
    }

    #[test]
    fn total_below_per_version_rejected() {
        let f = file("[documents]\nmax_bytes = 1000\nmax_total_bytes = 999\n");
        assert!(load(Some(f.path()), &no_env, false).is_err());
        let f = file("[notes]\nmax_bytes = 1000\nmax_total_bytes = 999\n");
        assert!(load(Some(f.path()), &no_env, false).is_err());
    }

    #[test]
    fn invalid_timezone_rejected() {
        for (tz, ok) in [("Mars/Base", false), ("system", true), ("Asia/Tokyo", true)] {
            let env = env_from(&[("CATNAP_TIMEZONE", tz)]);
            assert_eq!(load(None, &env, false).is_ok(), ok, "{tz}");
        }
    }

    #[test]
    fn allowed_hosts_default() {
        let env = env_from(&[("CATNAP_PUBLIC_URL", "https://x.ts.net:8443/app")]);
        let c = load(None, &env, false).unwrap();
        for h in ["127.0.0.1", "localhost", "x.ts.net"] {
            assert!(c.server.allowed_hosts.iter().any(|a| a == h), "{h} missing");
        }
    }

    #[test]
    fn allowed_hosts_env_overrides() {
        let env = env_from(&[("CATNAP_ALLOWED_HOSTS", "a.example, b.example")]);
        let c = load(None, &env, false).unwrap();
        assert_eq!(c.server.allowed_hosts, vec!["a.example", "b.example"]);
    }

    #[test]
    fn env_overrides_file() {
        let f = file("[server]\nbind = \"127.0.0.1:1111\"\ndata_dir = \"/from/file\"\n");
        let env = env_from(&[("CATNAP_DATA_DIR", "/from/env")]);
        let c = load(Some(f.path()), &env, false).unwrap();
        assert_eq!(c.server.bind, "127.0.0.1:1111");
        assert_eq!(c.server.data_dir, std::path::PathBuf::from("/from/env"));
    }

    #[test]
    fn config_path_from_env() {
        let f = file("[server]\nbind = \"127.0.0.1:2222\"\n");
        let env = env_from(&[("CATNAP_CONFIG", f.path().to_str().unwrap())]);
        assert_eq!(
            load(None, &env, false).unwrap().server.bind,
            "127.0.0.1:2222"
        );
    }

    #[test]
    fn password_hash_file_env() {
        let f = file("$argon2id$v=19$abc\n");
        let env = env_from(&[("CATNAP_PASSWORD_HASH_FILE", f.path().to_str().unwrap())]);
        let c = load(None, &env, false).unwrap();
        assert_eq!(c.auth.password_hash.as_deref(), Some("$argon2id$v=19$abc"));
    }

    #[test]
    fn unknown_key_rejected() {
        let f = file("[server]\nbnid = \"x\"\n");
        assert!(load(Some(f.path()), &no_env, false).is_err());
    }
}
