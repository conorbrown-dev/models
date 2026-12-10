#!/usr/bin/env bash
# Build the hosted web version into dist/web/: a folder of plain static files
# that any web host can serve (Cloudflare Pages, Netlify, GitHub Pages, S3...).
#
#   crates/modeler-web/dist.sh           # build dist/web
#   crates/modeler-web/dist.sh serve     # build, then serve it at http://localhost:8080
#
# The host must serve over HTTPS (WebGPU needs a secure page; localhost counts)
# and send .wasm files as application/wasm, which every common host does.
# One-time setup is listed in build.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
crates/modeler-web/build.sh

out=dist/web
rm -rf "$out"
mkdir -p "$out/pkg"
# Only what the page loads: no type files, no source.
cp crates/modeler-web/www/{index.html,app.js,platform.js} "$out/"
cp crates/modeler-web/www/pkg/modeler_web.js crates/modeler-web/www/pkg/modeler_web_bg.wasm "$out/pkg/"

# Shrink the WebAssembly further if Binaryen's wasm-opt happens to be installed.
if command -v wasm-opt >/dev/null; then
  wasm-opt -Oz --enable-bulk-memory --enable-reference-types --enable-nontrapping-float-to-int \
    "$out/pkg/modeler_web_bg.wasm" -o "$out/pkg/modeler_web_bg.wasm.opt" \
    && mv "$out/pkg/modeler_web_bg.wasm.opt" "$out/pkg/modeler_web_bg.wasm"
fi

# Which version is this? Handy when a visitor reports a problem.
commit=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
dirty=""; git diff --quiet HEAD 2>/dev/null || dirty="+local changes"
printf '{"commit":"%s%s","built":"%s"}\n' "$commit" "$dirty" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$out/build.json"

# Caching: files keep their names, so tell browsers to check with the server
# each time (a cheap "not modified" answer when nothing changed) instead of
# showing an old page after an update. Understood by Netlify and Cloudflare
# Pages; other hosts ignore it and use their own settings.
cat > "$out/_headers" <<'HEADERS'
/*
  Cache-Control: no-cache
  X-Content-Type-Options: nosniff
  Referrer-Policy: no-referrer
HEADERS

echo
echo "Built $out:"
( cd "$out" && find . -type f ! -name _headers | sort | while read -r f; do
    raw=$(wc -c < "$f"); gz=$(gzip -9 -c "$f" | wc -c)
    printf '  %-28s %9d bytes  (%d compressed)\n' "$f" "$raw" "$gz"
  done )
echo "Upload the contents of $out to your host."

if [[ "${1:-}" == "serve" ]]; then
  cd "$out" && python3 -m http.server 8080
fi
