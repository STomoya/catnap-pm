use std::fmt;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, HeaderMap, IF_NONE_MATCH, LINK, RETRY_AFTER};

use crate::core::Error;

const API: &str = "https://api.github.com";

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .finish()
    }
}

#[derive(Debug)]
pub enum Resp {
    Ok {
        body: serde_json::Value,
        etag: Option<String>,
        next: Option<String>,
    },
    NotModified,
    NotFound,
    Unprocessable(String),
}

#[derive(Debug)]
pub enum GhError {
    Off,
    RateLimited { retry_after_secs: u64 },
    Status(u16),
    Network(String),
}

impl fmt::Display for GhError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GhError::Off => f.write_str("GitHub sync is off: no token configured"),
            GhError::RateLimited { retry_after_secs } => {
                write!(f, "rate limited for {retry_after_secs} s")
            }
            GhError::Status(s) => write!(f, "GitHub answered {s}"),
            GhError::Network(m) => write!(f, "network error: {m}"),
        }
    }
}

/// The token from `<var>`, else from the file named by `<var>_FILE` (Docker secrets); a trailing newline is dropped.
pub fn token_from(
    var: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<String>, Error> {
    if let Some(t) = env(var) {
        return Ok(Some(t));
    }
    let file_var = format!("{var}_FILE");
    let Some(path) = env(&file_var) else {
        return Ok(None);
    };
    let t = std::fs::read_to_string(&path)
        .map_err(|e| Error::Internal(format!("reading {file_var} ({path}): {e}")))?;
    Ok(Some(t.trim_end_matches(['\n', '\r']).to_string()))
}

impl Client {
    pub fn new(base: &str, token: Option<String>) -> Result<Client, Error> {
        // ring is required by the spec (aws-lc's license is not on the allowlist); rustls deprecates it only
        // for lacking post-quantum key exchange. Err means a provider is already installed, which is all we need.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent(concat!("catnap/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| Error::Internal(format!("building the GitHub client: {e}")))?;
        Ok(Client {
            http,
            base: base.trim_end_matches('/').to_string(),
            token: token.filter(|t| !t.is_empty()),
        })
    }

    pub fn from_env(cfg: &crate::config::Github) -> Result<Client, Error> {
        Client::new(API, token_from(&cfg.token_env, &|k| std::env::var(k).ok())?)
    }

    pub fn enabled(&self) -> bool {
        self.token.is_some()
    }

    /// `path_or_url` is an API path or a `next` link; links elsewhere are refused so the token stays with `base`.
    pub async fn get(
        &self,
        path_or_url: &str,
        etag: Option<&str>,
        timeout: Duration,
    ) -> Result<Resp, GhError> {
        let Some(token) = &self.token else {
            return Err(GhError::Off);
        };
        let url = self.url(path_or_url)?;
        let mut req = self
            .http
            .get(url)
            .timeout(timeout)
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header(AUTHORIZATION, format!("Bearer {token}"));
        if let Some(e) = etag {
            req = req.header(IF_NONE_MATCH, e);
        }
        let res = req.send().await.map_err(|e| GhError::Network(short(&e)))?;
        let status = res.status();
        let headers = res.headers().clone();
        match status {
            StatusCode::NOT_MODIFIED => Ok(Resp::NotModified),
            StatusCode::NOT_FOUND => Ok(Resp::NotFound),
            StatusCode::UNPROCESSABLE_ENTITY => {
                let body: serde_json::Value = res
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default();
                Ok(Resp::Unprocessable(
                    body["message"]
                        .as_str()
                        .unwrap_or("unprocessable")
                        .to_string(),
                ))
            }
            s if s.is_success() => {
                let bytes = res.bytes().await.map_err(|e| GhError::Network(short(&e)))?;
                let body = serde_json::from_slice(&bytes)
                    .map_err(|_| GhError::Network("bad response body".into()))?;
                Ok(Resp::Ok {
                    body,
                    etag: text(&headers, ETAG.as_str()),
                    next: next_link(&headers),
                })
            }
            s => Err(rate_limit(s, &headers).unwrap_or(GhError::Status(s.as_u16()))),
        }
    }

    fn url(&self, path_or_url: &str) -> Result<String, GhError> {
        if path_or_url.starts_with('/') {
            return Ok(format!("{}{path_or_url}", self.base));
        }
        let rest = path_or_url.strip_prefix(&self.base);
        if rest.is_some_and(|r| r.starts_with('/') || r.starts_with('?')) {
            return Ok(path_or_url.to_string());
        }
        Err(GhError::Network(
            "refusing to follow a link to another host".into(),
        ))
    }
}

fn short(e: &reqwest::Error) -> String {
    // reqwest's Display includes the URL, which never carries the token; keep it brief anyway.
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "could not connect"
    } else if e.is_decode() {
        "bad response body"
    } else {
        "request failed"
    };
    kind.to_string()
}

fn text(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn rate_limit(s: StatusCode, h: &HeaderMap) -> Option<GhError> {
    if s != StatusCode::FORBIDDEN && s != StatusCode::TOO_MANY_REQUESTS {
        return None;
    }
    if let Some(secs) = text(h, RETRY_AFTER.as_str()).and_then(|v| v.trim().parse::<u64>().ok()) {
        return Some(GhError::RateLimited {
            retry_after_secs: secs,
        });
    }
    let exhausted = text(h, "x-ratelimit-remaining").is_some_and(|v| v.trim() == "0");
    if !exhausted && s == StatusCode::FORBIDDEN {
        return None;
    }
    let now = jiff::Timestamp::now().as_second();
    let reset = text(h, "x-ratelimit-reset").and_then(|v| v.trim().parse::<i64>().ok());
    // GitHub's secondary limits ask for at least a minute when no reset time is given.
    let secs = reset.map_or(60, |r| u64::try_from(r - now).unwrap_or(0).max(1));
    Some(GhError::RateLimited {
        retry_after_secs: secs,
    })
}

fn next_link(h: &HeaderMap) -> Option<String> {
    let raw = text(h, LINK.as_str())?;
    raw.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params.contains("rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        })
    })
}
