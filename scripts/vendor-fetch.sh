#!/usr/bin/env bash
# Fetch the vendored web assets (htmx, JetBrains Mono) into src/web/static/vendor/ and record their SHA-256s.
set -euo pipefail

HTMX=2.0.11
JBM=2.304
OUT=src/web/static/vendor
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

mkdir -p "$OUT/htmx" "$OUT/jetbrains-mono"
curl -sSfL -o "$OUT/htmx/htmx.min.js" "https://unpkg.com/htmx.org@$HTMX/dist/htmx.min.js"
curl -sSfL -o "$OUT/htmx/LICENSE" "https://raw.githubusercontent.com/bigskysoftware/htmx/v$HTMX/LICENSE"
curl -sSfL -o "$TMP/jbm.zip" "https://github.com/JetBrains/JetBrainsMono/releases/download/v$JBM/JetBrainsMono-$JBM.zip"
unzip -q "$TMP/jbm.zip" -d "$TMP/jbm"
cp "$TMP/jbm/fonts/webfonts/JetBrainsMono-Regular.woff2" "$TMP/jbm/fonts/webfonts/JetBrainsMono-Bold.woff2" "$OUT/jetbrains-mono/"
cp "$TMP/jbm/OFL.txt" "$OUT/jetbrains-mono/OFL.txt"

{
  echo "htmx $HTMX (0BSD) https://github.com/bigskysoftware/htmx"
  echo "JetBrains Mono $JBM (OFL-1.1) https://github.com/JetBrains/JetBrainsMono"
  echo
  (cd "$OUT" && sha256sum htmx/* jetbrains-mono/*)
} > "$OUT/VERSIONS"
cat "$OUT/VERSIONS"
