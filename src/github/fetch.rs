use std::time::Duration;

use serde_json::Value;

use crate::core::links::{FetchOutcome, Fetched, GithubFetch, LinkKind};
use crate::github::{Client, Resp};

/// Spec 9: link_github asks GitHub with a short timeout and falls back to an unsynced link.
const LINK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TITLE_CHARS: usize = 200;

impl GithubFetch for Client {
    async fn fetch(&self, repo: &str, kind: LinkKind, reference: &str) -> FetchOutcome {
        let path = match kind {
            LinkKind::Issue => format!("/repos/{repo}/issues/{reference}"),
            LinkKind::Pr => format!("/repos/{repo}/pulls/{reference}"),
            LinkKind::Commit => format!("/repos/{repo}/commits/{reference}"),
        };
        match self.get(&path, None, LINK_TIMEOUT).await {
            Ok(Resp::Ok { body, etag, .. }) => parse(kind, reference, &body, etag),
            Ok(Resp::NotFound) => FetchOutcome::NotFound,
            Ok(Resp::Unprocessable(_)) if kind == LinkKind::Commit => FetchOutcome::Ambiguous,
            Ok(Resp::Unprocessable(m)) => FetchOutcome::Unavailable(format!("GitHub refused: {m}")),
            Ok(Resp::NotModified) => FetchOutcome::Unavailable("unexpected 304".into()),
            Err(e) => FetchOutcome::Unavailable(e.to_string()),
        }
    }
}

fn parse(kind: LinkKind, reference: &str, b: &Value, etag: Option<String>) -> FetchOutcome {
    let s = |k: &str| b[k].as_str().unwrap_or_default().to_string();
    let f = match kind {
        LinkKind::Commit => Fetched {
            external_id: s("sha").to_ascii_lowercase(),
            title: first_line(b["commit"]["message"].as_str().unwrap_or_default()),
            state: None,
            url: s("html_url"),
            is_pr: false,
            etag,
        },
        LinkKind::Pr => Fetched {
            external_id: reference.to_string(),
            title: s("title"),
            state: Some(pr_state(b)),
            url: s("html_url"),
            is_pr: true,
            etag,
        },
        LinkKind::Issue => Fetched {
            external_id: reference.to_string(),
            title: s("title"),
            state: Some(s("state")),
            url: s("html_url"),
            is_pr: b.get("pull_request").is_some_and(|p| !p.is_null()),
            etag,
        },
    };
    FetchOutcome::Found(f)
}

/// GitHub reports merged PRs as `closed`; `merged_at` tells them apart.
pub(crate) fn pr_state(b: &Value) -> String {
    if b["merged_at"].is_string() {
        return "merged".into();
    }
    b["state"].as_str().unwrap_or("open").to_string()
}

pub(crate) fn first_line(message: &str) -> String {
    message
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}
