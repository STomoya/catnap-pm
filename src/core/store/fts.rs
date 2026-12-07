use crate::core::Error;

const MAX_FTS_CHARS: usize = 500;

/// Runs an FTS5 query; if the database rejects it (invalid FTS syntax), retries once with the
/// text as a quoted phrase, which is always valid syntax. A real database failure fails twice.
pub(crate) fn match_with_fallback<T>(
    q: &str,
    run: impl Fn(&str) -> Result<T, Error>,
) -> Result<T, Error> {
    if q.chars().count() > MAX_FTS_CHARS {
        return Err(Error::Validation(format!(
            "search text must be at most {MAX_FTS_CHARS} characters"
        )));
    }
    if q.trim().is_empty() {
        return Err(Error::Validation("search text must not be empty".into()));
    }
    // FTS5 stops reading at NUL, so even the quoted-phrase fallback would fail as `internal`.
    if q.contains('\0') {
        return Err(Error::Validation("search text must not contain NUL".into()));
    }
    match run(q) {
        Err(Error::Internal(_)) => run(&phrase(q)),
        other => other,
    }
}

fn phrase(q: &str) -> String {
    format!("\"{}\"", q.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_escapes_quotes() {
        assert_eq!(phrase(r#"a "b" c"#), r#""a ""b"" c""#);
    }

    #[test]
    fn falls_back_once_on_internal_errors_only() {
        let calls = std::cell::Cell::new(0);
        let r: Result<(), Error> = match_with_fallback("x(", |q| {
            calls.set(calls.get() + 1);
            if q.starts_with('"') {
                Ok(())
            } else {
                Err(Error::Internal("fts5: syntax error".into()))
            }
        });
        assert!(r.is_ok());
        assert_eq!(calls.get(), 2);
        let r: Result<(), Error> =
            match_with_fallback("x", |_| Err(Error::Validation("no".into())));
        assert_eq!(r.unwrap_err().code(), "validation");
    }
}
