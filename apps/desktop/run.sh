#!/usr/bin/env bash
# Build the WebAssembly viewport, then build and open the desktop window.
# macOS needs the Xcode command line tools (xcode-select --install).
# Linux needs: libwebkit2gtk-4.1-dev build-essential libssl-dev libxdo-dev
#   libayatana-appindicator3-dev librsvg2-dev (Debian/Ubuntu names).
# One-time setup for the WebAssembly part is listed in crates/modeler-web/build.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
crates/modeler-web/build.sh
# The page is baked into the program when it is built, so a rebuild is
# needed after the page or the WebAssembly changes.
touch apps/desktop/src-tauri/build.rs
cargo run --manifest-path apps/desktop/src-tauri/Cargo.toml
