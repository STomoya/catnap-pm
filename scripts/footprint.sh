#!/usr/bin/env bash
# Idle RSS gate (spec 12.4): seed the deterministic fixture, start the release build, measure RSS.
set -euo pipefail

MAX_MB="${FOOTPRINT_MAX_MB:-30}"
PORT="${FOOTPRINT_PORT:-18787}"
IDLE_SECONDS="${FOOTPRINT_IDLE_SECONDS:-5}"
BIN=target/release/catnap

cargo build --release --quiet

DATA="$(mktemp -d)"
PID=""
cleanup() {
  [ -n "$PID" ] && kill "$PID" 2>/dev/null && wait "$PID" 2>/dev/null
  rm -rf "$DATA"
}
trap cleanup EXIT

export CATNAP_DATA_DIR="$DATA/data" CATNAP_BIND="127.0.0.1:$PORT" RUST_LOG=warn
"$BIN" dev seed --tasks 5000 >/dev/null
"$BIN" serve &
PID=$!

for _ in $(seq 1 50); do
  "$BIN" healthcheck 2>/dev/null && break
  sleep 0.2
done
"$BIN" healthcheck

sleep "$IDLE_SECONDS"
RSS_KB="$(ps -o rss= -p "$PID" | tr -d ' ')"
awk -v kb="$RSS_KB" -v max="$MAX_MB" 'BEGIN { printf "idle RSS: %.1f MB (budget %d MB)\n", kb / 1024, max }'
if [ "$RSS_KB" -gt $((MAX_MB * 1024)) ]; then
  echo "footprint check FAILED: idle RSS over budget" >&2
  exit 1
fi
