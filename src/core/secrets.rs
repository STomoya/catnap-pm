//! Credential-shaped text detection for notes and the Clipboard (spec 5.13). Warn-only: callers ask before saving.

use std::sync::LazyLock;

use regex::Regex;

/// `(name, prefix, body, identifier_guard, body prefixes to skip)`. Each regex is
/// `(?:^|[^A-Za-z0-9])` + prefix + body; the guard skips a body made only of `[a-z_-]` (a code identifier).
type RuleSpec = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    &'static [&'static str],
);

const ANY20: &str = r"[A-Za-z0-9_-]{20,}";

static RULES: &[RuleSpec] = &[
    (
        "GitHub token",
        r"(?:gh[pousr]_|github_pat_)",
        r"[A-Za-z0-9_]{20,}",
        true,
        &[],
    ),
    ("Catnap token", r"catnap_", r"[A-Za-z0-9_-]{43}", false, &[]),
    (
        "AWS access key ID",
        r"(?:AKIA|ASIA)",
        r"[A-Z0-9]{16}",
        false,
        &[],
    ),
    ("Anthropic API key", r"sk-ant-", ANY20, true, &[]),
    // `sk-ant-` and `sk-or-v1-` have their own rules, so they are not reported twice.
    (
        "OpenAI-style API key",
        r"sk-(?:proj-|svcacct-)?",
        ANY20,
        true,
        &["ant-", "or-v1-"],
    ),
    ("OpenRouter API key", r"sk-or-v1-", ANY20, true, &[]),
    ("Hugging Face token", r"hf_", ANY20, true, &[]),
    ("Groq API key", r"gsk_", ANY20, true, &[]),
    ("xAI API key", r"xai-", ANY20, true, &[]),
    ("Perplexity API key", r"pplx-", ANY20, true, &[]),
    ("Replicate token", r"r8_", ANY20, true, &[]),
    ("NVIDIA API key", r"nvapi-", ANY20, true, &[]),
    ("Voyage API key", r"pa-", ANY20, true, &[]),
    ("Tavily API key", r"tvly-", ANY20, true, &[]),
    (
        "Slack token",
        r"xox[abprs]-",
        r"[A-Za-z0-9-]{10,}",
        true,
        &[],
    ),
    ("Google API key", r"AIza", r"[A-Za-z0-9_-]{35}", false, &[]),
    ("Google AI Studio key", r"AQ\.", ANY20, true, &[]),
    (
        "PEM private key",
        r"-----BEGIN ",
        r"(?:[A-Z0-9]+ )*PRIVATE KEY-----",
        false,
        &[],
    ),
    (
        "JWT",
        r"eyJ",
        r"[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
        false,
        &[],
    ),
    ("GitLab token", r"glpat-", ANY20, true, &[]),
    ("npm token", r"npm_", r"[A-Za-z0-9]{36}", false, &[]),
    ("PyPI token", r"pypi-", r"[A-Za-z0-9_-]{50,}", true, &[]),
    ("Docker Hub token", r"dckr_pat_", ANY20, true, &[]),
    (
        "SendGrid API key",
        r"SG\.",
        r"[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}",
        false,
        &[],
    ),
    (
        "Stripe live key",
        r"(?:sk|rk)_live_",
        r"[A-Za-z0-9]{20,}",
        true,
        &[],
    ),
    (
        "Stripe webhook secret",
        r"whsec_",
        r"[A-Za-z0-9]{20,}",
        true,
        &[],
    ),
    (
        "Slack webhook URL",
        r"https://hooks\.slack\.com/services/",
        r"[A-Za-z0-9_/-]{20,}",
        false,
        &[],
    ),
    (
        "Discord webhook URL",
        r"https://(?:ptb\.|canary\.)?discord(?:app)?\.com/api/webhooks/",
        r"[0-9]{5,}/[A-Za-z0-9_-]{20,}",
        false,
        &[],
    ),
    (
        "Discord bot token",
        r"[MNO]",
        r"[A-Za-z0-9_-]{23,27}\.[A-Za-z0-9_-]{6,7}\.[A-Za-z0-9_-]{27,}",
        false,
        &[],
    ),
    (
        "Telegram bot token",
        r"",
        r"[0-9]{8,10}:[A-Za-z0-9_-]{35}",
        false,
        &[],
    ),
    (
        "DigitalOcean token",
        r"dop_v1_",
        r"[a-f0-9]{64}",
        false,
        &[],
    ),
    (
        "Shopify token",
        r"shp(?:at|ca|pa|ss)_",
        r"[a-fA-F0-9]{32}",
        false,
        &[],
    ),
    (
        "Tailscale key",
        r"tskey-(?:auth|api|client|scim)-",
        r"[A-Za-z0-9_-]{10,}",
        true,
        &[],
    ),
    ("Notion token", r"ntn_", r"[A-Za-z0-9]{20,}", true, &[]),
    (
        "Linear API key",
        r"lin_api_",
        r"[A-Za-z0-9]{20,}",
        true,
        &[],
    ),
    ("Supabase token", r"sbp_", r"[a-f0-9]{40}", false, &[]),
    (
        "URL with password",
        r"[A-Za-z][A-Za-z0-9+.-]*://",
        r"[^\s:/@<>]+:[^\s/@<>]+@[^\s/@<>]+",
        false,
        &[],
    ),
    (
        "Authorization header",
        r"(?i:authorization)\s*:\s*(?i:bearer|basic|token)\s+",
        r"[A-Za-z0-9._~+/=-]{20,}",
        false,
        &[],
    ),
    (
        "AWS secret access key",
        r#"(?i:aws_secret_access_key)\s*[=:]\s*["']?"#,
        r"[A-Za-z0-9/+=]{40}",
        false,
        &[],
    ),
];

struct Rule {
    name: &'static str,
    re: Regex,
    identifier_guard: bool,
    skip: &'static [&'static str],
}

static PATTERNS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    RULES
        .iter()
        .filter_map(|&(name, prefix, body, identifier_guard, skip)| {
            match Regex::new(&format!("(?:^|[^A-Za-z0-9])(?:{prefix})(?P<body>{body})")) {
                Ok(re) => Some(Rule {
                    name,
                    re,
                    identifier_guard,
                    skip,
                }),
                Err(e) => {
                    tracing::error!(rule = name, error = %e, "secret pattern does not compile");
                    None
                }
            }
        })
        .collect()
});

impl Rule {
    fn hits(&self, text: &str) -> bool {
        self.re.captures_iter(text).any(|c| {
            let body = c.name("body").map_or("", |m| m.as_str());
            let identifier = self.identifier_guard
                && body
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'-');
            !identifier && !self.skip.iter().any(|p| body.starts_with(p))
        })
    }
}

/// Names of the credential patterns found in `text`, in table order, each once. Never the matched text.
pub fn scan(text: &str) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = Vec::new();
    for r in PATTERNS.iter() {
        if !found.contains(&r.name) && r.hits(text) {
            found.push(r.name);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test samples are assembled at runtime (`|` marks a split) so the source holds no credential-shaped literal.
    fn s(parts: &str) -> String {
        parts.replace('|', "")
    }

    fn mixed(n: usize) -> String {
        "aB3dE5gH7jK9mN1pQ2sT4vW6yZ8"
            .chars()
            .cycle()
            .take(n)
            .collect()
    }

    fn hex(n: usize) -> String {
        "0123456789abcdef".chars().cycle().take(n).collect()
    }

    /// `(name, matching sample, look-alike that must not match)` for every rule.
    fn cases() -> Vec<(&'static str, String, String)> {
        vec![
            (
                "GitHub token",
                s("gh|p_") + &mixed(36),
                s("gh|p_") + "lowercase_identifier_name",
            ),
            (
                "GitHub token",
                s("github|_pat_") + &mixed(40),
                s("github|_pat_") + "short1",
            ),
            (
                "Catnap token",
                s("cat|nap_") + &mixed(43),
                s("cat|nap_") + &mixed(20),
            ),
            (
                "AWS access key ID",
                s("AK|IA") + "ABCDEFGHIJ234567",
                s("AK|IA") + "abcdefghij234567",
            ),
            (
                "AWS access key ID",
                s("AS|IA") + "ABCDEFGHIJ234567",
                "MASIA".to_string() + "ABCDEFGHIJ234567",
            ),
            (
                "Anthropic API key",
                s("sk-|ant-api03-") + &mixed(40),
                s("sk-|ant-") + "api_key_placeholder_text",
            ),
            (
                "OpenAI-style API key",
                s("sk-|proj-") + &mixed(40),
                "task-management-notes-and-more".into(),
            ),
            (
                "OpenAI-style API key",
                s("sk|-") + &mixed(48),
                s("sk|-") + "lowercase-words-only-here",
            ),
            (
                "OpenRouter API key",
                s("sk-|or-v1-") + &hex(64),
                s("sk-|or-v1-") + "some_lowercase_identifier",
            ),
            (
                "Hugging Face token",
                s("h|f_") + &mixed(34),
                "hf_hub_download_with_retries".into(),
            ),
            (
                "Groq API key",
                s("gs|k_") + &mixed(52),
                s("gs|k_") + "lowercase_identifier_name",
            ),
            (
                "xAI API key",
                s("xa|i-") + &mixed(80),
                s("xa|i-") + "lowercase-identifier-name",
            ),
            (
                "Perplexity API key",
                s("pp|lx-") + &mixed(48),
                s("pp|lx-") + "lowercase-identifier-name",
            ),
            (
                "Replicate token",
                s("r|8_") + &mixed(37),
                s("r|8_") + "lowercase_identifier_name",
            ),
            (
                "NVIDIA API key",
                s("nv|api-") + &mixed(64),
                s("nv|api-") + "lowercase-identifier-name",
            ),
            (
                "Voyage API key",
                s("p|a-") + &mixed(40),
                "pa-ssthrough-config-option".into(),
            ),
            (
                "Tavily API key",
                s("tv|ly-") + &mixed(32),
                s("tv|ly-") + "lowercase-identifier-name",
            ),
            (
                "Slack token",
                s("xo|xb-") + "1234567890-" + &mixed(24),
                s("xo|xb-") + "123",
            ),
            (
                "Google API key",
                s("AI|za") + &mixed(35),
                s("AI|za") + &mixed(10),
            ),
            (
                "Google AI Studio key",
                s("AQ|.") + &mixed(40),
                s("AQ|.") + "lowercase_identifier_name",
            ),
            (
                "PEM private key",
                s("-----BEGIN RSA PRIV|ATE KEY-----"),
                "-----BEGIN PUBLIC KEY-----".into(),
            ),
            (
                "PEM private key",
                s("-----BEGIN PRIV|ATE KEY-----"),
                "-----BEGIN CERTIFICATE-----".into(),
            ),
            (
                "JWT",
                s("ey|J") + &mixed(20) + "." + &mixed(30) + "." + &mixed(30),
                s("ey|J") + &mixed(20) + "." + &mixed(30),
            ),
            (
                "GitLab token",
                s("gl|pat-") + &mixed(20),
                s("gl|pat-") + "lowercase-identifier-name",
            ),
            (
                "npm token",
                s("np|m_") + &mixed(36),
                s("np|m_") + &mixed(10),
            ),
            (
                "PyPI token",
                s("py|pi-") + &mixed(60),
                s("py|pi-") + &mixed(30),
            ),
            (
                "Docker Hub token",
                s("dckr|_pat_") + &mixed(27),
                s("dckr|_pat_") + "lowercase_identifier_name",
            ),
            (
                "SendGrid API key",
                s("S|G.") + &mixed(22) + "." + &mixed(43),
                s("S|G.") + "onlyonesegment",
            ),
            (
                "Stripe live key",
                s("sk_|live_") + &mixed(24),
                s("sk_|test_") + &mixed(24),
            ),
            (
                "Stripe live key",
                s("rk_|live_") + &mixed(24),
                s("rk_|live_") + "lowercase_identifier_name",
            ),
            (
                "Stripe webhook secret",
                s("wh|sec_") + &mixed(32),
                s("wh|sec_") + "lowercase_identifier_name",
            ),
            (
                "Slack webhook URL",
                s("https://hooks.sl|ack.com/services/T0000/B0000/") + &mixed(24),
                "https://hooks.slack.com/".into(),
            ),
            (
                "Discord webhook URL",
                s("https://disc|ord.com/api/webhooks/123456789012345678/") + &mixed(68),
                "https://discord.com/api/webhooks/".into(),
            ),
            (
                "Discord bot token",
                s("M|T") + &mixed(22) + "." + &mixed(6) + "." + &mixed(38),
                s("M|T") + &mixed(22) + "." + &mixed(6),
            ),
            (
                "Telegram bot token",
                s("123456|789:") + &mixed(35),
                "1234567:short".into(),
            ),
            (
                "DigitalOcean token",
                s("do|p_v1_") + &hex(64),
                s("do|p_v1_") + &hex(10),
            ),
            (
                "Shopify token",
                s("shp|at_") + &hex(32),
                s("shp|at_") + &hex(10),
            ),
            (
                "Tailscale key",
                s("tskey|-auth-") + &mixed(30),
                s("tskey|-auth-") + "lowercase-identifier-name",
            ),
            (
                "Notion token",
                s("nt|n_") + &mixed(46),
                s("nt|n_") + "abcdefghijklmnopqrstuvwxyz",
            ),
            (
                "Linear API key",
                s("lin|_api_") + &mixed(40),
                s("lin|_api_") + "abcdefghijklmnopqrstuvwxyz",
            ),
            (
                "Supabase token",
                s("sb|p_") + &hex(40),
                s("sb|p_") + &hex(12),
            ),
            (
                "URL with password",
                s("postgres://app:hunt|er2@db.example:5432/app"),
                "https://user@host.example/path".into(),
            ),
            (
                "URL with password",
                s("https://user:p4ss|word@host.example"),
                "https://user:<password>@host.example".into(),
            ),
            (
                "Authorization header",
                s("Authorization: Bear|er ") + &mixed(40),
                "Authorization: Bearer <token>".into(),
            ),
            (
                "Authorization header",
                s("authorization: Basic ") + &mixed(24),
                "Authorization: Basic short".into(),
            ),
            (
                "AWS secret access key",
                s("aws_secret_|access_key = ") + &mixed(40),
                "aws_secret_access_key = <your secret here>".into(),
            ),
        ]
    }

    #[test]
    fn every_rule_compiles() {
        assert_eq!(PATTERNS.len(), RULES.len());
    }

    #[test]
    fn each_pattern_matches_its_sample() {
        for (name, sample, _) in cases() {
            let text = format!("see {sample} here");
            assert!(
                scan(&text).contains(&name),
                "{name} should match {sample:?}, got {:?}",
                scan(&text)
            );
        }
    }

    #[test]
    fn look_alikes_do_not_match() {
        for (name, _, look_alike) in cases() {
            let found = scan(&format!("see {look_alike} here"));
            assert!(
                found.is_empty(),
                "{look_alike:?} (look-alike for {name}) matched {found:?}"
            );
        }
    }

    #[test]
    fn every_rule_has_a_case() {
        let named: Vec<&str> = cases().into_iter().map(|c| c.0).collect();
        for r in RULES {
            assert!(named.contains(&r.0), "no test case for {}", r.0);
        }
    }

    #[test]
    fn prefix_needs_boundary() {
        let text = format!("x{}{}", s("gh|p_"), mixed(36));
        assert!(scan(&text).is_empty());
        let text = format!("({}{})", s("gh|p_"), mixed(36));
        assert_eq!(scan(&text), vec!["GitHub token"]);
    }

    #[test]
    fn guard_skips_only_identifier_matches() {
        let text = format!(
            "hf_hub_download_with_retries and {}{}",
            s("h|f_"),
            mixed(34)
        );
        assert_eq!(scan(&text), vec!["Hugging Face token"]);
    }

    #[test]
    fn scan_returns_names_not_text() {
        let token = s("gh|p_") + &mixed(36);
        let found = scan(&format!("token: {token}"));
        assert_eq!(found, vec!["GitHub token"]);
        assert!(found.iter().all(|n| !n.contains(&token[4..])));
    }

    #[test]
    fn multiple_patterns_deduplicated() {
        let gh = s("gh|p_") + &mixed(36);
        let aws = s("AK|IA") + "ABCDEFGHIJ234567";
        let text = format!("{aws}\n{gh}\n{gh}x\n{aws}");
        assert_eq!(scan(&text), vec!["GitHub token", "AWS access key ID"]);
    }

    #[test]
    fn anthropic_key_is_not_also_openai() {
        assert_eq!(
            scan(&(s("sk-|ant-api03-") + &mixed(40))),
            vec!["Anthropic API key"]
        );
        assert_eq!(
            scan(&(s("sk-|or-v1-") + &hex(64))),
            vec!["OpenRouter API key"]
        );
    }

    #[test]
    fn plain_prose_is_clean() {
        let text = "Remember to ask the team about task-management-notes and the pa-ssthrough-config-option.\n\
                    Use `hf_hub_download_with_retries` and visit https://example.com/docs.";
        assert!(scan(text).is_empty(), "{:?}", scan(text));
    }
}
