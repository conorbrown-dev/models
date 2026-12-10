# Windows version of dist.sh. Builds the hosted web version into dist\web:
# a folder of plain static files that any web host can serve.
# With -Serve it also serves the result at http://localhost:8080
# (open it in Chrome or Edge).
param([switch]$Serve)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")

& "$PSScriptRoot\build.ps1"
if ($LASTEXITCODE -ne 0) { throw "build.ps1 failed" }

$out = "dist\web"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force "$out\pkg" | Out-Null
foreach ($f in "index.html", "app.js", "platform.js") { Copy-Item "crates\modeler-web\www\$f" $out }
foreach ($f in "modeler_web.js", "modeler_web_bg.wasm") { Copy-Item "crates\modeler-web\www\pkg\$f" "$out\pkg" }

# Shrink the WebAssembly further if Binaryen's wasm-opt happens to be installed.
if (Get-Command wasm-opt -ErrorAction SilentlyContinue) {
  wasm-opt -Oz --enable-bulk-memory --enable-reference-types --enable-nontrapping-float-to-int "$out\pkg\modeler_web_bg.wasm" -o "$out\pkg\modeler_web_bg.wasm.opt"
  if ($LASTEXITCODE -eq 0) { Move-Item -Force "$out\pkg\modeler_web_bg.wasm.opt" "$out\pkg\modeler_web_bg.wasm" }
}

# Which version is this? Handy when a visitor reports a problem.
$commit = "unknown"; $dirty = ""
if (Get-Command git -ErrorAction SilentlyContinue) {
  $commit = (git rev-parse --short HEAD 2>$null)
  git diff --quiet HEAD 2>$null
  if ($LASTEXITCODE -ne 0) { $dirty = "+local changes" }
}
$built = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
Set-Content -NoNewline -Encoding ascii "$out\build.json" "{`"commit`":`"$commit$dirty`",`"built`":`"$built`"}`n"

# Caching: files keep their names, so tell browsers to check with the server
# each time instead of showing an old page after an update. Understood by
# Netlify and Cloudflare Pages; other hosts use their own settings.
Set-Content -Encoding ascii "$out\_headers" "/*`n  Cache-Control: no-cache`n  X-Content-Type-Options: nosniff`n  Referrer-Policy: no-referrer`n"

Write-Host ""
Write-Host "Built ${out}:"
Get-ChildItem $out -Recurse -File | Where-Object Name -ne "_headers" | ForEach-Object {
  "  {0,-28} {1,9} bytes" -f $_.FullName.Substring((Resolve-Path $out).Path.Length + 1), $_.Length
}
Write-Host "Upload the contents of $out to your host."

if ($Serve) {
  Set-Location $out
  Write-Host "Open http://localhost:8080 in Chrome or Edge (Ctrl+C to stop)"
  if (Get-Command python -ErrorAction SilentlyContinue) { python -m http.server 8080 }
  elseif (Get-Command py -ErrorAction SilentlyContinue) { py -m http.server 8080 }
  else { throw "Python is needed to serve the page: install it from python.org, or serve the dist\web folder with any static web server." }
}
