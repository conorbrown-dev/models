# Desktop shell (Tauri)

A Tauri window that shows the page from `crates/modeler-web/www`. The page
draws the 3D viewport with WebAssembly and WebGPU; this shell only hosts it and
knows nothing about the 3D code. It is a separate Rust project on purpose, so
the main workspace (`cargo test --workspace`) does not pull in Tauri.

Run it:

```bash
apps/desktop/run.sh          # macOS or Linux
```
```powershell
apps\desktop\run.ps1         # Windows
```

What to expect depends on the operating system's web view, because Tauri uses
the one that comes with the system:

| Platform | Web view | 3D viewport |
|---|---|---|
| Windows | WebView2 (Chromium) | should work |
| macOS | WKWebView | works on macOS 26 and later only |
| Linux | WebKitGTK | **no WebGPU** (checked: the window opens and the page says so) |

If WebGPU is missing, the window still opens and the status line at the bottom
shows `failed: ... no WebGPU` followed by the web view's identification text.
Please send me that text, with your macOS or Windows version.

Files: `src-tauri/tauri.conf.json` (window and where the page comes from),
`src-tauri/capabilities/default.json` (what the page may do: nothing extra yet),
`src-tauri/src/main.rs` (starts the window).
