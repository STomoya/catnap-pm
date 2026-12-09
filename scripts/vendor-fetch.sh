#!/usr/bin/env bash
# Fetch the vendored web assets (htmx, JetBrains Mono, Frappe Gantt) into src/web/static/vendor/ and record their SHA-256s.
set -euo pipefail

HTMX=2.0.11
JBM=2.304
FRAPPE=1.0.3
OUT=src/web/static/vendor
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

mkdir -p "$OUT/htmx" "$OUT/jetbrains-mono" "$OUT/frappe-gantt"
curl -sSfL -o "$OUT/htmx/htmx.min.js" "https://unpkg.com/htmx.org@$HTMX/dist/htmx.min.js"
curl -sSfL -o "$OUT/htmx/LICENSE" "https://raw.githubusercontent.com/bigskysoftware/htmx/v$HTMX/LICENSE"
curl -sSfL -o "$TMP/jbm.zip" "https://github.com/JetBrains/JetBrainsMono/releases/download/v$JBM/JetBrainsMono-$JBM.zip"
unzip -q "$TMP/jbm.zip" -d "$TMP/jbm"
cp "$TMP/jbm/fonts/webfonts/JetBrainsMono-Regular.woff2" "$TMP/jbm/fonts/webfonts/JetBrainsMono-Bold.woff2" "$OUT/jetbrains-mono/"
cp "$TMP/jbm/OFL.txt" "$OUT/jetbrains-mono/OFL.txt"
curl -sSfL -o "$OUT/frappe-gantt/frappe-gantt.umd.js" "https://unpkg.com/frappe-gantt@$FRAPPE/dist/frappe-gantt.umd.js"
curl -sSfL -o "$OUT/frappe-gantt/frappe-gantt.css" "https://unpkg.com/frappe-gantt@$FRAPPE/dist/frappe-gantt.css"
curl -sSfL -o "$OUT/frappe-gantt/LICENSE" "https://raw.githubusercontent.com/frappe/gantt/v$FRAPPE/license.txt"

{
  echo "htmx $HTMX (0BSD) https://github.com/bigskysoftware/htmx"
  echo "JetBrains Mono $JBM (OFL-1.1) https://github.com/JetBrains/JetBrainsMono"
  echo "Frappe Gantt $FRAPPE (MIT) https://github.com/frappe/gantt"
  echo
  (cd "$OUT" && sha256sum htmx/* jetbrains-mono/* frappe-gantt/*)
} > "$OUT/VERSIONS"
cat "$OUT/VERSIONS"
