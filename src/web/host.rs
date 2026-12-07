use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Rejects requests whose `Host` is not allowlisted (421) or whose `Origin` names another host (403).
/// Guards every route against DNS rebinding and cross-site requests to a private address.
pub async fn check_host(
    State(allowed): State<Arc<Vec<String>>>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    if !host.is_some_and(|h| authority_allowed(h, &allowed)) {
        return (StatusCode::MISDIRECTED_REQUEST, "host not allowed").into_response();
    }
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let ok = origin
            .to_str()
            .ok()
            .and_then(|o| o.split_once("://"))
            .is_some_and(|(_, authority)| authority_allowed(authority, &allowed));
        if !ok {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }
    next.run(req).await
}

/// An entry without a port matches the host on any port; an entry with a port must match exactly.
fn authority_allowed(authority: &str, allowed: &[String]) -> bool {
    let (host, port) = split_authority(authority);
    allowed.iter().any(|entry| {
        let (eh, ep) = split_authority(entry);
        eh.eq_ignore_ascii_case(host) && (ep.is_none() || ep == port)
    })
}

fn split_authority(a: &str) -> (&str, Option<&str>) {
    if let Some(rest) = a.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((h, tail)) => (h, tail.strip_prefix(':')),
            None => (a, None),
        };
    }
    if a.matches(':').count() > 1 {
        return (a, None);
    }
    match a.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
        _ => (a, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn matching_rules() {
        let a = list(&["localhost", "example.com:8443", "::1"]);
        assert!(authority_allowed("localhost", &a));
        assert!(authority_allowed("LOCALHOST:8787", &a));
        assert!(authority_allowed("example.com:8443", &a));
        assert!(!authority_allowed("example.com:80", &a));
        assert!(!authority_allowed("example.com", &a));
        assert!(authority_allowed("[::1]:8787", &a));
        assert!(!authority_allowed("localhost.evil.example", &a));
        assert!(!authority_allowed("evil.example", &a));
    }
}
