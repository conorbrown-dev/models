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
click select, shift-click add, ctrl-click toggle, Ctrl+Z undo, 1/2/3 display
modes, G grid, H frame all, and O / V / E / F to pick objects / points / edges / faces, and X to extrude the selected faces (Shift+X inward), and L to loop cut along the selected edge (Shift+L for two cuts), S to smooth (subdivide) the selected object, B to bevel the selected edges, or to cut off the selected points in point mode (Shift+B wider), N to choose how round the bevel is (1, 2, 4 or 8 strips; the window title shows it), Q to switch to box select (drag a rectangle; Shift adds, Ctrl subtracts) T to let box select reach hidden things (x-ray), and M / R / C to show the move / rotate / scale handles (press the same key again to hide them). P switches which way the handles point: the world's axes, the active object's own axes (local), or the screen (right, up, toward you); the window title shows it. The move and scale handles also have three small squares near the middle: drag one to move (or scale) on two axes at once, leaving the third alone. Drag a handle to transform what is selected: whole objects in object mode, or the selected points, edges and faces in the other modes. Hold Ctrl to snap, Esc to cancel a drag, Ctrl+Z to undo it afterwards. Ctrl+S saves the project to `untitled.modeler` in the folder you started from (or to the file you opened), and Ctrl+O reloads it; start the viewer with a file name (`viewer my.modeler`) to open that file. Undo history and selection are not saved.

## Browser version (WebGPU canvas)

```powershell
.\crates\modeler-web\build.ps1 -Serve
```

The first run installs the WebAssembly target and `wasm-bindgen-cli` for you
(a few minutes). Serving needs Python; then open http://localhost:8080.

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

## The web page and the desktop window

`crates\modeler-web\build.ps1 -Serve` serves the editor page at
http://localhost:8080 (Chrome or Edge), and `apps\desktop\run.ps1` opens the same
page in a desktop window. Both have a toolbar with every tool, an outliner, and
the same keys as the viewer. Ctrl+S saves, Ctrl+Shift+S saves as, Ctrl+O opens a
`.modeler` file, Ctrl+I imports a `.glb`, `.gltf` or `.obj` model into the scene
(choose a `.bin` together with a `.gltf` if it has one; `.fbx` is not supported
yet), and unsaved work is kept as a safety copy that the next visit
offers back with a "Restore autosave" button.

`crates\modeler-web\dist.ps1` builds the hosted version into `dist\web` (see HOSTING.md).

Unsaved work is shown with a dot (web) or `*` (viewer) before the file name. The web page asks before discarding it; the viewer asks you to repeat Ctrl+O, Escape or the close button.

The viewer has no text boxes, so exact bevel numbers are given when it starts: `viewer my.modeler --bevel-width 0.4 --bevel-segments 5 --extrude-distance 1.5 --loop-cuts 3`. Bad numbers are explained and the viewer does not start. Shift+B bevels twice as wide as the width given, Shift+X extrudes inward by the distance given, and Shift+L makes twice as many cuts.
