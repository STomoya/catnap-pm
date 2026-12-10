pub mod auth;
pub mod autolink;
pub mod calendar;
pub(crate) mod critical_path;
pub mod deps;
pub mod documents;
pub mod error;
pub mod events;
pub mod filters;
pub mod gantt;
pub(crate) mod graph;
pub mod idempotency;
pub mod links;
pub mod notes;
pub mod ordering;
pub mod projects;
pub mod schedule;
pub mod search;
pub mod secrets;
pub mod sessions;
pub(crate) mod shift;
pub mod store;
pub mod sync;
pub mod task_list;
pub mod tasks;
pub mod types;
pub mod undo;

use std::fmt;

pub use error::Error;

/// Who performs a change. Derived from the authenticated credential, never from request input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Me,
    Agent(String),
    Github,
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Actor::Me => f.write_str("me"),
            Actor::Agent(name) => write!(f, "agent:{name}"),
            Actor::Github => f.write_str("github"),
        }
    }
}

/// The acting user and actor, passed into every core call.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub user_id: i64,
    pub actor: Actor,
}
