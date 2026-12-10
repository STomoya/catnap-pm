# Catnap

Catnap is a lightweight project manager for one person and their coding agents. It is a single Rust binary that serves a web UI (list, board, calendar, Gantt, docs, notes) and an MCP server at `/mcp`, and stores everything in one SQLite file. It idles under 30 MB of memory and is designed to run on a Raspberry Pi, a Mac, or in Docker, behind a VPN.

## Tools

| Tool | Needed for |
|---|---|
| Rust toolchain (stable) | building, `make check` |
| [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) (`cargo install cargo-deny --locked`) | `make check` |
| [cross](https://github.com/cross-rs/cross) (`cargo install cross --locked`, plus Docker or Podman) | `make build-linux-x86_64`, `make build-linux-aarch64` |
| Docker with Compose | `make docker`, `make up` |
| [cargo-about](https://github.com/EmbarkStudios/cargo-about) (`cargo install cargo-about --locked --features cli`) | `make licenses`, after changing dependencies |

`make` with no arguments lists every target. `make check` (format, clippy, tests, cargo-deny, footprint) is the gate before merging.

## Build and run

```sh
make build                      # target/release/catnap for this machine
make build-linux-aarch64        # static binary for a Raspberry Pi (64-bit OS)
make build-linux-x86_64         # static binary for Linux x86_64
make build-macos                # on an Apple Silicon Mac
make run                        # dev server on 127.0.0.1:8787 with ./dev-data
```

A binary copied to a Mac from elsewhere needs `xattr -d com.apple.quarantine catnap`; one built locally does not. Intel Macs and Windows are not supported.

### Configuration

Pass `--config <path>` or set `CATNAP_CONFIG`. Every key is optional; these are the defaults (Linux):

```toml
[server]
bind = "127.0.0.1:8787"
data_dir = "/var/lib/catnap"          # macOS: ~/Library/Application Support/catnap; Docker: /data
timezone = "system"                   # or an IANA name such as "Asia/Tokyo"
# public_url = "https://catnap.example.ts.net"   # cookies are Secure when this is https
# allowed_hosts = ["catnap.example.ts.net", "127.0.0.1", "localhost"]  # default: bind host, localhost, public_url host
max_body_bytes = 2097152
# tls_cert = "/etc/catnap/cert.pem"   # set both to serve HTTPS yourself
# tls_key  = "/etc/catnap/key.pem"

[github]
token_env = "CATNAP_GITHUB_TOKEN"     # the token, or a file path in CATNAP_GITHUB_TOKEN_FILE
poll_interval_minutes = 5
auto_start_on_pr_open = false
auto_complete_on_merge = false
```

The `[auth]`, `[documents]`, `[notes]` and `[limits]` sections tune login rate limits, storage quotas and the agent loop guard; their defaults suit one person.

Environment variables override the file: `CATNAP_BIND`, `CATNAP_DATA_DIR`, `CATNAP_TIMEZONE`, `CATNAP_PUBLIC_URL`, `CATNAP_ALLOWED_HOSTS` (comma-separated), `CATNAP_PASSWORD_HASH` or `CATNAP_PASSWORD_HASH_FILE`, `CATNAP_ALLOW_ANY_INTERFACE=1`, and the GitHub token variable. Catnap refuses to bind `0.0.0.0` or `[::]` unless `--allow-any-interface` is given.

### First start

```sh
catnap set-password                                    # enables the web login
catnap token create --name claude-code --scope write   # prints the token once
catnap token list
catnap token revoke claude-code
```

Tokens can also be minted and revoked under Settings in the web UI. Every token starts with `catnap_` followed by 43 base64url characters; add `catnap_[A-Za-z0-9_-]{43}` to your secret scanner.

## Connecting Claude Code

```sh
claude mcp add --transport http catnap https://catnap.example.ts.net/mcp \
  --header "Authorization: Bearer catnap_..."
```

Or commit a project `.mcp.json` that reads the token from your environment:

```json
{
  "mcpServers": {
    "catnap": {
      "type": "http",
      "url": "https://catnap.example.ts.net/mcp",
      "headers": { "Authorization": "Bearer ${CATNAP_TOKEN}" }
    }
  }
}
```

A blurb for your agent instructions (`CLAUDE.md` or similar):

> Track work in catnap through its MCP tools. Pick the next task with `get_schedule`: start from its `ready` list, favoring tasks on the critical path. Post progress and decisions with `add_comment` on the task as you go. Never guess task keys: look them up with `list_tasks` or `search`. Pass `expected_revision` from the last read when updating a task.

## HTTPS

Browsers treat plain `http://` on anything but localhost as insecure (no `Secure` cookies, restricted clipboard), so use HTTPS even inside a VPN. Two options:

**Tailscale (simplest).** Keep catnap on `127.0.0.1:8787` and let Tailscale terminate HTTPS with a valid certificate:

```sh
tailscale serve --bg 8787
```

Then set `public_url = "https://<machine>.<tailnet>.ts.net"` and add that name to `allowed_hosts`.

**Built-in TLS.** Over a bare WireGuard tunnel, set `tls_cert` and `tls_key` (PEM) in `[server]`, bind the VPN address, and set `public_url` to the `https://` address. A reverse proxy in front works too.

## Linux (systemd)

```sh
sudo useradd --system --no-create-home --shell /usr/sbin/nologin catnap
sudo install -m 0755 catnap /usr/local/bin/catnap
sudo install -d -m 0755 /etc/catnap
sudo touch /etc/catnap/catnap.toml                  # put your settings here
sudo install -m 0600 /dev/null /etc/catnap/env      # optional: CATNAP_GITHUB_TOKEN=...
sudo cp packaging/systemd/catnap.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now catnap
```

Data lives in `/var/lib/catnap` (mode 0700, created by systemd). Run maintenance commands as the service user; catnap refuses to touch a database it does not own:

```sh
sudo -u catnap catnap --config /etc/catnap/catnap.toml set-password
sudo -u catnap catnap --config /etc/catnap/catnap.toml token create --name claude-code --scope write
```

**Raspberry Pi:** build with `make build-linux-aarch64` and copy `target/aarch64-unknown-linux-musl/release/catnap`. Keep the data directory on an SSD or USB drive, not the SD card, and never on an NFS/SMB share or a synced folder (Dropbox, iCloud, Google Drive): those break SQLite's locking.

## macOS (launchd)

```sh
catnap service install --config ~/catnap.toml     # writes and loads ~/Library/LaunchAgents/dev.catnap.plist
catnap service uninstall
```

Logs go to `~/Library/Logs/catnap/`. The agent runs only while you are logged in and the Mac is awake; for always-on use, prefer a Pi or Docker.

## Docker

```sh
make up        # docker compose up --build -d, for this machine's architecture
make logs
make down      # stops; the data volume is kept
docker compose exec catnap /catnap set-password
docker compose exec catnap /catnap token create --name claude-code --scope write
```

- **Port mapping.** `compose.yaml` publishes on `127.0.0.1:8787`. To reach it over a VPN, change it to the host's VPN address, for example `"10.8.0.2:8787:8787"`, and add that address (or your tailnet name) to `CATNAP_ALLOWED_HOSTS`; any other `Host` gets 421. Never use a bare `"8787:8787"`: that publishes on every interface.
- **Time zone.** The image has no zone database of its own, so `system` means UTC. Set `CATNAP_TIMEZONE` (the sample uses `Asia/Tokyo`).
- **Secrets.** Never bake them into the image. Use environment variables or Docker secrets with `CATNAP_GITHUB_TOKEN_FILE` and `CATNAP_PASSWORD_HASH_FILE` (see the commented lines in `compose.yaml`).
- **Volumes.** Data lives in the named volume `catnap-data`. On Docker Desktop for Mac, keep it a named volume: bind mounts to a host folder are slow and can corrupt SQLite's WAL.
- **Hardening.** The image is `scratch` with only the binary, CA certificates and license files, running as UID 10001. Compose adds a read-only root, no capabilities, `no-new-privileges` and a 128 MB memory limit. Run one replica only.
- **Other architectures.** The supported path is building on the machine that runs it (an Apple Silicon Mac and a Pi are both arm64). For another architecture, `docker buildx build --platform linux/amd64 -t catnap:local .`.

## Backups and restore

```sh
catnap backup /path/to/catnap-2026-12-10.db                   # online, safe while running; file mode 0600
docker compose exec catnap /catnap backup /data/backup.db     # Docker; copy it out with docker compose cp
docker compose --profile litestream up -d                     # continuous replication to the catnap-replica volume
```

Restore drill (do it once before you need it):

1. Stop catnap (`systemctl stop catnap` or `catnap service uninstall`).
2. Copy the backup over `<data_dir>/catnap.db` and delete any `catnap.db-wal` and `catnap.db-shm` next to it.
3. Make it owned by the service user with mode 0600 (`chown catnap: … && chmod 0600 …`).
4. Start catnap and check a task you know exists.

In Docker the image has no shell, so restore through a throwaway container. The volume name is prefixed with the compose project (the directory name); `docker volume ls` shows it.

```sh
docker compose cp catnap:/data/backup.db ./backup.db       # while running: copy a backup out
docker compose stop catnap
docker run --rm -v <project>_catnap-data:/data -v "$PWD":/b alpine sh -c \
  'cp /b/backup.db /data/catnap.db && rm -f /data/catnap.db-wal /data/catnap.db-shm && chown 10001:10001 /data/catnap.db && chmod 600 /data/catnap.db'
docker compose start catnap
```

Backups hold everything, including every stored version of every note. Keep them on encrypted storage.

## Document sync

`catnap docs` copies a project's documents to a local directory and back, so you can edit specs in your editor and keep them out of the repo's history. It talks to the running server over `/mcp`, so it needs no config file and never opens the database.

```sh
catnap token create --name docs-cli --scope write   # once, on the server
export CATNAP_TOKEN=catnap_...                       # or put it in ~/.config/catnap/agent-token
catnap docs pull CAT ./docs-local --url https://catnap.example.ts.net
# edit files...
catnap docs push CAT ./docs-local --url https://catnap.example.ts.net
```

- `--url` defaults to `http://127.0.0.1:8787`, or set `CATNAP_URL`. The token never goes on the command line.
- Add the directory to `.gitignore`. Pull records each file's revision and hash in `<dir>/.catnap-docs.json`.
- Pull leaves alone any file you edited since the last pull; push refuses to overwrite a document someone changed on the server. `--force` overrides either. Both list what they skipped and exit with status 1.
- Push skips unchanged files, and lists without uploading any file the server would reject (bad path, not UTF-8 text, over 512 KiB).
- Deletions are never synced in either direction. Delete documents in the web UI.
- Large transfers hit the MCP rate limit; both commands wait and retry on their own.

## Notes and the Clipboard: no secrets

Notes and the Clipboard are stored as plain text in SQLite, readable by anyone with the login or the database file, and old versions and backups keep copies. Do not store passwords, API keys or tokens there; use a password manager. Catnap warns before saving text that looks like a credential, but the warning is a safety net, not a vault.

## GitHub integration

Create a fine-grained personal access token limited to the repositories you track, with read-only access to Contents, Issues, Pull requests (Metadata is added automatically). Catnap never writes to GitHub. Put the token in `CATNAP_GITHUB_TOKEN` (or a file named by `CATNAP_GITHUB_TOKEN_FILE`). Without a token, GitHub sync is off and links are stored unsynced.

## License

Catnap is licensed under the Apache License 2.0 (`LICENSE`). Third-party notices for every compiled crate and embedded asset are in `THIRD_PARTY.md`, which is also served at `/licenses` in the web UI and shipped in the Docker image at `/usr/share/doc/catnap/`. The Catnap name and logo are not licensed for use as the name or logo of a derived product.
