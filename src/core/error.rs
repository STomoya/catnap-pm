/// Errors returned by core. Each variant maps to one error code in the spec.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Validation(String),
    /// The record changed since the caller read it; `current` is the record as it is now.
    #[error("{message}")]
    Conflict {
        message: String,
        current_revision: i64,
        current: serde_json::Value,
    },
    #[error("this idempotency key was already used with different arguments or for another tool")]
    IdempotencyKeyReused,
    /// Carries a message naming the cycle path.
    #[error("{0}")]
    Cycle(String),
    #[error("this token has read scope; this call needs a write token")]
    Forbidden,
    #[error("rate limited; retry after {retry_after_seconds} seconds")]
    RateLimited { retry_after_seconds: u64 },
    #[error("the same call was repeated too many times within 60 seconds")]
    LoopDetected,
    #[error(
        "The same error has occurred repeatedly. Stop retrying this call and report the problem to the user."
    )]
    RepeatedErrors,
    /// Names of the matched credential patterns, never the matched text.
    #[error("this looks like a credential ({}); notes are not for secrets", patterns.join(", "))]
    SecretSuspected { patterns: Vec<&'static str> },
    /// Storage or IO failure. Interfaces log the detail and show clients a generic message.
    #[error("internal error: {0}")]
    Internal(String),
}

impl Error {
    /// The spec's error code for this error.
    pub fn code(&self) -> &'static str {
        match self {
            Error::NotFound(_) => "not_found",
            Error::Validation(_) => "validation",
            Error::Conflict { .. } => "conflict",
            Error::IdempotencyKeyReused => "idempotency_key_reused",
            Error::Cycle(_) => "cycle",
            Error::Forbidden => "forbidden",
            Error::RateLimited { .. } => "rate_limited",
            Error::LoopDetected => "loop_detected",
            Error::RepeatedErrors => "repeated_errors",
            Error::SecretSuspected { .. } => "secret_suspected",
            Error::Internal(_) => "internal",
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Internal(e.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Internal(e.to_string())
    }
}
