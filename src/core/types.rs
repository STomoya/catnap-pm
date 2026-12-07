use std::fmt;

use serde::Serialize;

use crate::core::Error;

/// A project key such as `CAT`: an uppercase letter followed by 1 to 9 uppercase letters or digits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ProjectKey(String);

impl ProjectKey {
    pub fn parse(s: &str) -> Result<ProjectKey, Error> {
        if is_project_key(s) {
            return Ok(ProjectKey(s.to_string()));
        }
        Err(Error::Validation(format!(
            "invalid project key {s:?}: use 2 to 10 characters A-Z and 0-9, starting with a letter"
        )))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn is_project_key(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=10).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// The current UTC time in the stored format, e.g. `2026-12-02T09:30:00.000Z`.
pub fn now_utc() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_utc_format() {
        let s = now_utc();
        assert_eq!(s.len(), 24, "{s}");
        assert!(
            s.ends_with('Z') && s.as_bytes()[10] == b'T' && s.as_bytes()[19] == b'.',
            "{s}"
        );
    }
}
