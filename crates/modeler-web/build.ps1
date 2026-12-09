# Windows version of build.sh. Builds the WebAssembly viewport into www/pkg,
# and with -Serve also serves it at http://localhost:8080
# (open it in a recent Chrome or Edge, which have WebGPU).
#
# One-time setup:
#   rustup target add wasm32-unknown-unknown
#   cargo install wasm-bindgen-cli --version 0.2.130 --locked   # must match Cargo.lock
param([switch]$Serve)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")
cargo build -p modeler-web --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir crates/modeler-web/www/pkg `
  target/wasm32-unknown-unknown/release/modeler_web.wasm
if ($Serve) {
  Set-Location crates/modeler-web/www
  python -m http.server 8080   # or: py -m http.server 8080
}
