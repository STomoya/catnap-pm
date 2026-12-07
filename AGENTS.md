# Instructions for the Agents

## Fundamentals

Catnap is a single-user, lightweight project management app: one Rust binary (axum, rusqlite/SQLite WAL) serving a server-rendered web UI (htmx) and an MCP server at `/mcp`. Idle RSS must stay under 30 MB.

The spec (`local/spec/<date>/spec.md`, gitignored and kept outside the repo), `mcp-tools.json`, and the schema in `migrations/` are authoritative. If the spec is missing, ask the owner instead of guessing. Run `make check` (fmt check, clippy `-D warnings`, tests, cargo-deny, footprint) before reporting work as done.

## Git

- Never commit to `main`. Work on a branch named with Conventional Branch prefixes: `feature/`, `bugfix/`, `hotfix/`, `chore/`, `release/`, e.g. `feature/cat-42-board-drag-drop`.
- Use Conventional Commits (`feat(core): ...`, `fix(store): ...`). Keep commits small and focused.
- Do not push or merge unless asked.

## Spec

- If the spec is ambiguous, or the code would need to deviate from it, stop and ask. Never deviate silently.
- Schema changes go in a new numbered migration. Never edit an applied migration.

## Architecture

- All business logic lives in `core`. The web UI, MCP handlers and sync worker only translate and call `core`.
- SQL lives only in `core::store`.
- The actor (`me`, `agent:<name>`, `github`) comes from the authenticated credential, never from request input.
- Every mutation of shared data goes through the single event-writing path: `BEGIN IMMEDIATE`, validate, write, append `events`, in one transaction. No ad-hoc writes. Only the exceptions listed in the spec are exempt.
- SQL is parameterized only. Never build it from strings. Task filters go through the one filter compiler in `store`.
- All date arithmetic goes through the single calendar-day helper.

## Errors

- `core` uses a typed `thiserror` enum that maps 1:1 to the spec's error codes. `anyhow` is only for `main` and the CLI.
- No `unwrap`, `expect` or `panic!` outside tests. Release builds use `panic=abort`, so a panic kills the process.

## Hard bans

- No `unsafe` (`#![forbid(unsafe_code)]`) unless explicitly approved.
- No `println!`, `eprintln!` or `dbg!` outside tests. Use `tracing`, and never log tokens, passwords, request bodies, or note or clipboard content.
- No blocking calls on the tokio runtime. rusqlite and file IO go through `spawn_blocking` or the dedicated writer.

## Dependencies

- Ask before adding any crate or vendored asset. State its license (checked with `cargo-deny`, must be on the `deny.toml` allowlist) and its footprint cost.

## Testing

- Every behavior change comes with tests. For `core` rules (cycles, shifting, revisions, readiness, undo), write a failing test first.

## Style

- Leave formatting to `cargo fmt` and clippy (`make fmt`, `make lint`). Never hand-fix wrapping or style.
- Comments explain why only, never restate the code. Rustdoc only on `pub` items in `core`.
- Keep functions small, use early returns, avoid deep nesting, and keep handlers thin. Split a function that does more than one job.
- Report check results honestly. If `make check` fails or cannot run, say so. Never claim done, and never weaken a check or `deny` rule to make it pass.
