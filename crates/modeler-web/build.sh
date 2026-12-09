#!/usr/bin/env bash
# Build the WebAssembly viewport into www/pkg, then serve www/ and open
# http://localhost:8080 in a browser with WebGPU (recent Chrome/Edge, or Safari 26+).
#
# On Windows use build.ps1 instead.
#
# One-time setup:
#   rustup target add wasm32-unknown-unknown
#   cargo install wasm-bindgen-cli --version 0.2.130 --locked   # must match Cargo.lock
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -p modeler-web --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir crates/modeler-web/www/pkg \
  target/wasm32-unknown-unknown/release/modeler_web.wasm
if [[ "${1:-}" == "serve" ]]; then
  cd crates/modeler-web/www && python3 -m http.server 8080
fi
