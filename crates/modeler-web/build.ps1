# Windows version of build.sh. Builds the WebAssembly viewport into www/pkg,
# and with -Serve also serves it at http://localhost:8080
# (open it in a recent Chrome or Edge, which have WebGPU).
#
# Installs anything missing on first run (the WebAssembly target and
# wasm-bindgen-cli, which takes a few minutes to compile once).
param([switch]$Serve)
$ErrorActionPreference = "Stop"

# PowerShell does not stop when a program fails, so check each one.
function Run {
  & $args[0] $args[1..($args.Length - 1)]
  if ($LASTEXITCODE -ne 0) { throw "Command failed: $($args -join ' ')" }
}

Set-Location (Join-Path $PSScriptRoot "..\..")

if (-not (rustup target list --installed | Select-String "wasm32-unknown-unknown")) {
  Write-Host "Installing the WebAssembly target..."
  Run rustup target add wasm32-unknown-unknown
}

# The tool's version must match the wasm-bindgen version in Cargo.lock.
$lock = Get-Content Cargo.lock -Raw
if ($lock -notmatch 'name = "wasm-bindgen"\r?\nversion = "([^"]+)"') { throw "Could not find the wasm-bindgen version in Cargo.lock" }
$wanted = $Matches[1]
$have = $null
if (Get-Command wasm-bindgen -ErrorAction SilentlyContinue) {
  $have = ((wasm-bindgen --version) -split " ")[1]
}
if ($have -ne $wanted) {
  Write-Host "Installing wasm-bindgen-cli $wanted (one-time, a few minutes)..."
  Run cargo install wasm-bindgen-cli --version $wanted --locked --force
}

Run cargo build -p modeler-web --target wasm32-unknown-unknown --release
Run wasm-bindgen --target web --out-dir crates/modeler-web/www/pkg target/wasm32-unknown-unknown/release/modeler_web.wasm
Write-Host "Built crates/modeler-web/www/pkg"

if ($Serve) {
  Set-Location crates/modeler-web/www
  Write-Host "Open http://localhost:8080 in Chrome or Edge (Ctrl+C to stop)"
  if (Get-Command python -ErrorAction SilentlyContinue) { python -m http.server 8080 }
  elseif (Get-Command py -ErrorAction SilentlyContinue) { py -m http.server 8080 }
  else { throw "Python is needed to serve the page: install it from python.org, or serve the www folder with any static web server." }
}
