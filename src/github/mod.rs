//! GitHub REST access and the polling sync worker. Decisions and writes live in `core`.
pub mod client;

pub use client::{Client, GhError, Resp};
