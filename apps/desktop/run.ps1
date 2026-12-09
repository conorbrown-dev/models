# Windows: build the WebAssembly viewport, then build and open the desktop window.
# Needs the WebView2 runtime (already part of Windows 11, and of recent Windows 10)
# and the Visual Studio C++ build tools that Rust already requires.
$ErrorActionPreference = "Stop"
function Run {
  & $args[0] $args[1..($args.Length - 1)]
  if ($LASTEXITCODE -ne 0) { throw "Command failed: $($args -join ' ')" }
}
Set-Location (Join-Path $PSScriptRoot "..\..")
& "$PSScriptRoot\..\..\crates\modeler-web\build.ps1"
# The page is baked into the program when it is built, so touch build.rs to
# make sure a rebuild picks up the new page and WebAssembly.
(Get-Item apps\desktop\src-tauri\build.rs).LastWriteTime = Get-Date
Run cargo run --manifest-path apps/desktop/src-tauri/Cargo.toml
