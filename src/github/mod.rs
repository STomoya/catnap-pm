//! GitHub REST access and the polling sync worker. Decisions and writes live in `core`.
pub mod client;
pub mod fetch;
pub mod sync;

pub use client::{Client, GhError, Resp, token_from};
pub use sync::{CycleReport, SyncNowError, Syncer, spawn_worker};
