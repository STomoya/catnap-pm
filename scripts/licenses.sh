#!/usr/bin/env bash
# Regenerates the crate section of THIRD_PARTY.md (spec 13.1); the hand-written parts stay as they are.
set -euo pipefail

command -v cargo-about >/dev/null || {
  echo "cargo-about not found; install with: cargo install cargo-about --locked --features cli" >&2
  exit 1
}

OUT="$(mktemp)"
trap 'rm -f "$OUT" "$OUT.new"' EXIT
cargo about generate --locked about.hbs >"$OUT"
STAMP="Cargo.lock SHA-256: $(sha256sum Cargo.lock | cut -d' ' -f1)"

awk -v gen="$OUT" -v stamp="$STAMP" '
  /<!-- crates:begin -->/ {
    print; print ""; print stamp; print ""
    while ((getline line < gen) > 0) print line
    skip = 1; next
  }
  /<!-- crates:end -->/ { skip = 0 }
  !skip
' THIRD_PARTY.md >"$OUT.new"
grep -q "<!-- crates:end -->" "$OUT.new" || { echo "THIRD_PARTY.md lacks the crates markers" >&2; exit 1; }
mv "$OUT.new" THIRD_PARTY.md
echo "THIRD_PARTY.md updated"
