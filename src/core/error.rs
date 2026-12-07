/// Errors returned by core. Each variant maps to one error code in the spec.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Storage or IO failure; details go to logs, clients see a generic message.
    #[error("internal error: {0}")]
    Internal(String),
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
