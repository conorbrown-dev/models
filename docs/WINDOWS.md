# Running on Windows

Everything except the Linux-only parts builds for Windows. I could not run it
on Windows from the cloud session, but the whole workspace, every example and
the embedding experiment pass `cargo check` for a Windows target, so what is
left is things only a real run can show. Please report anything that fails.

## One-time setup

1. Install Rust from https://rustup.rs (accept the default MSVC toolchain).
2. Install the "Desktop development with C++" workload from the Visual Studio
   Build Tools (rustup will tell you if it is missing).
3. Graphics: nothing extra. wgpu uses DirectX 12 or Vulkan through your normal
   NVIDIA driver.

## Run in PowerShell

```powershell
git clone https://github.com/conorbrown-dev/models
cd models
git checkout claude/upbeat-albattani-niimoe

cargo test                                          # 103 tests
cargo run -p modeler-render --example viewer        # the native window
cargo run -p modeler-render --example render_png -- out   # PNGs, no window needed
```

Viewer controls: left-drag orbit, right-drag or shift-drag pan, wheel zoom,
click select, ctrl-click toggle, Ctrl+Z undo, 1/2/3 display modes, G grid, F frame.

## Browser version (WebGPU canvas)

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
.\crates\modeler-web\build.ps1 -Serve     # needs Python; then open http://localhost:8080
```

Use a recent Chrome or Edge; both have WebGPU on Windows.

## Embedding experiment (native viewport behind a web UI)

```powershell
cd experiments\viewport-embed
cargo run
```

This needs the WebView2 runtime, which Windows 10/11 normally already has.
It sets the "do not paint over the child web view" flag Windows requires. The
Linux problem I saw (black hole where the 3D scene should be) may not happen on
Windows; whether the 3D scene shows through the hole is exactly what to report.
