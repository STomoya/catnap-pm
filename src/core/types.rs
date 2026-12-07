use std::fmt;

use serde::{Deserialize, Serialize};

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

/// A task key such as `CAT-42`: project key, `-`, and a sequence number starting at 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskKey {
    pub project: ProjectKey,
    pub seq: i64,
}

impl TaskKey {
    pub fn parse(s: &str) -> Result<TaskKey, Error> {
        let invalid = || {
            Error::Validation(format!(
                "invalid task key {s:?}: expected a key like CAT-42"
            ))
        };
        let (project, seq) = s.rsplit_once('-').ok_or_else(invalid)?;
        if !is_project_key(project) || seq.is_empty() || !seq.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let seq: i64 = seq.parse().map_err(|_| invalid())?;
        if seq < 1 {
            return Err(invalid());
        }
        Ok(TaskKey {
            project: ProjectKey(project.to_string()),
            seq,
        })
    }
}

impl fmt::Display for TaskKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.project, self.seq)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Backlog,
    Todo,
    Doing,
    Blocked,
    Done,
    Cancelled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Backlog => "backlog",
            Status::Todo => "todo",
            Status::Doing => "doing",
            Status::Blocked => "blocked",
            Status::Done => "done",
            Status::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Result<Status, Error> {
        Ok(match s {
            "backlog" => Status::Backlog,
            "todo" => Status::Todo,
            "doing" => Status::Doing,
            "blocked" => Status::Blocked,
            "done" => Status::Done,
            "cancelled" => Status::Cancelled,
            _ => return Err(Error::Validation(format!("unknown status {s:?}"))),
        })
    }

    /// Done or cancelled (spec section 5.2).
    pub fn is_finished(self) -> bool {
        matches!(self, Status::Done | Status::Cancelled)
    }
}

/// Parses a strict `YYYY-MM-DD` calendar date; `field` names the input in the error.
pub fn parse_date(field: &str, s: &str) -> Result<jiff::civil::Date, Error> {
    let invalid = || {
        Error::Validation(format!(
            "{field} must be a valid date in YYYY-MM-DD form, got {s:?}"
        ))
    };
    if s.len() != 10 {
        return Err(invalid());
    }
    let d = jiff::civil::Date::strptime("%Y-%m-%d", s).map_err(|_| invalid())?;
    // strptime accepts unpadded fields; a round trip rejects them.
    if d.strftime("%Y-%m-%d").to_string() != s {
        return Err(invalid());
    }
    Ok(d)
}

/// The current UTC time in the stored format, e.g. `2026-12-02T09:30:00.000Z`.
pub fn now_utc() -> String {
    utc_string(jiff::Timestamp::now())
}

/// The timestamp format used in every `*_at` column, so strings compare in time order.
pub fn utc_string(t: jiff::Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// For `Option<Option<T>>` fields: distinguishes an absent field (`None`) from `null` (`Some(None)`).
/// Use with `#[serde(default, deserialize_with = "deserialize_some")]`.
pub fn deserialize_some<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    <Option<T> as serde::Deserialize>::deserialize(d).map(Some)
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
