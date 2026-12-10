use std::sync::LazyLock;

use regex::Regex;

use crate::core::links::Source;

/// The parts of a PR the rules read. `commit_messages` is `None` when the commits were not fetched.
pub struct PrText<'a> {
    pub branch: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub commit_messages: Option<&'a [String]>,
}

static KEY: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z][a-z0-9]{1,9}-[0-9]+").ok());
static VERB: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?|refs?)\b[:\s]+([a-z][a-z0-9]{1,9}-[0-9]+(?:\s*,\s*(?:and\s+)?[a-z][a-z0-9]{1,9}-[0-9]+)*)",
    )
    .ok()
});

fn alnum_at(text: &str, i: usize) -> bool {
    text.as_bytes()
        .get(i)
        .is_some_and(u8::is_ascii_alphanumeric)
}

/// Key-shaped whole tokens, uppercased. Existence is checked against the database by the caller.
pub(crate) fn whole_token_keys(text: &str) -> Vec<String> {
    let Some(re) = KEY.as_ref() else {
        return Vec::new();
    };
    re.find_iter(text)
        .filter(|m| (m.start() == 0 || !alnum_at(text, m.start() - 1)) && !alnum_at(text, m.end()))
        .map(|m| m.as_str().to_ascii_uppercase())
        .collect()
}

fn trailer_keys(messages: &[String]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|m| m.lines())
        .filter_map(|line| {
            let line = line.trim_start();
            let (head, rest) = line.split_at_checked(5)?;
            head.eq_ignore_ascii_case("task:").then_some(rest)
        })
        .flat_map(whole_token_keys)
        .collect()
}

fn verb_keys(text: &str) -> Vec<String> {
    let Some(re) = VERB.as_ref() else {
        return Vec::new();
    };
    re.captures_iter(text)
        .filter_map(|c| c.get(1))
        .filter(|g| !alnum_at(text, g.end()))
        .flat_map(|g| whole_token_keys(g.as_str()))
        .collect()
}

/// Task keys a PR names, each with the first rule that found it (spec 9: branch, trailer, pr_body).
pub fn candidates(pr: &PrText) -> Vec<(String, Source)> {
    let found = whole_token_keys(pr.branch)
        .into_iter()
        .map(|k| (k, Source::Branch))
        .chain(
            trailer_keys(pr.commit_messages.unwrap_or_default())
                .into_iter()
                .map(|k| (k, Source::Trailer)),
        )
        .chain(
            verb_keys(pr.title)
                .into_iter()
                .chain(verb_keys(pr.body))
                .map(|k| (k, Source::PrBody)),
        );
    let mut out: Vec<(String, Source)> = Vec::new();
    for (k, s) in found {
        if !out.iter().any(|(seen, _)| *seen == k) {
            out.push((k, s));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr<'a>(
        branch: &'a str,
        title: &'a str,
        body: &'a str,
        commits: Option<&'a [String]>,
    ) -> PrText<'a> {
        PrText {
            branch,
            title,
            body,
            commit_messages: commits,
        }
    }

    fn keys(c: &[(String, Source)]) -> Vec<(&str, Source)> {
        c.iter().map(|(k, s)| (k.as_str(), *s)).collect()
    }

    #[test]
    fn branch_rule_variants() {
        for b in ["cat-42-fix-login", "task/CAT-42-fix", "feature/cat-42"] {
            assert_eq!(
                keys(&candidates(&pr(b, "", "", None))),
                vec![("CAT-42", Source::Branch)],
                "{b}"
            );
        }
    }

    #[test]
    fn whole_tokens_only() {
        let k = whole_token_keys("XCAT-42 CAT-421 CAT-42a ABCDEFGHIJK-1");
        assert_eq!(k, vec!["XCAT-42".to_string(), "CAT-421".to_string()]);
        assert!(!k.contains(&"CAT-42".to_string()));
        assert!(whole_token_keys("CAT-4.2").contains(&"CAT-4".to_string()));
        assert_eq!(whole_token_keys("x-cat-7"), vec!["CAT-7".to_string()]);
    }

    #[test]
    fn utf8_is_a_candidate_shape() {
        assert_eq!(whole_token_keys("UTF-8"), vec!["UTF-8".to_string()]);
    }

    #[test]
    fn trailer_rule() {
        let m = vec![
            "fix\n\nTask: CAT-1, CAT-2".to_string(),
            "task: cat-3".to_string(),
            "see Task: CAT-9".to_string(),
        ];
        assert_eq!(
            keys(&candidates(&pr("main", "", "", Some(&m)))),
            vec![
                ("CAT-1", Source::Trailer),
                ("CAT-2", Source::Trailer),
                ("CAT-3", Source::Trailer)
            ]
        );
    }

    #[test]
    fn trailer_skipped_when_commits_unknown() {
        assert!(candidates(&pr("main", "", "", None)).is_empty());
    }

    #[test]
    fn pr_body_verbs() {
        for v in [
            "Closes", "closed", "close", "Fixes", "fixed", "fix", "Resolves", "resolved",
            "resolve", "Refs", "ref",
        ] {
            let body = format!("{v} CAT-5");
            assert_eq!(
                keys(&candidates(&pr("main", "", &body, None))),
                vec![("CAT-5", Source::PrBody)],
                "{v}"
            );
        }
        assert_eq!(
            keys(&candidates(&pr("main", "", "Closes CAT-1, CAT-2", None))),
            vec![("CAT-1", Source::PrBody), ("CAT-2", Source::PrBody)]
        );
        assert_eq!(
            keys(&candidates(&pr("main", "Fixes: cat-7 login", "", None))),
            vec![("CAT-7", Source::PrBody)]
        );
        assert!(candidates(&pr("main", "", "mentions CAT-6 only", None)).is_empty());
        assert!(candidates(&pr("main", "", "prefixes CAT-6", None)).is_empty());
    }

    #[test]
    fn precedence_first_rule_wins() {
        let m = vec!["Task: CAT-7".to_string()];
        assert_eq!(
            keys(&candidates(&pr("cat-7-x", "", "Fixes CAT-7", Some(&m)))),
            vec![("CAT-7", Source::Branch)]
        );
        assert_eq!(
            keys(&candidates(&pr("main", "", "Fixes CAT-7", Some(&m)))),
            vec![("CAT-7", Source::Trailer)]
        );
    }
}
