# Viewport embedding: findings

Question: can a 3D viewport drawn by our Rust renderer sit next to a web UI
(outliner, properties, timeline) in a desktop app, on macOS (M1 Pro) and on a
Windows/Linux desktop (RTX 4070 Ti SUPER)?

There are two ways to do it, and both were prototyped.

## Path A: draw the viewport on a WebGPU canvas inside the web UI

`crates/modeler-web` compiles the same renderer to WebAssembly and draws on a
`<canvas>`. The web page, not Rust, owns the window, so panels and viewport
share one layout and there is nothing platform-specific to embed.

**Verified here:** in headless Chromium (software WebGPU, no real GPU) the
output matches the native renderer, colours included, and orbit, zoom and the
display-mode buttons work from an ordinary HTML page. The live render loop ran
at about 60 callbacks per second with no GPU errors.

**Verified on your Windows desktop (RTX 4070 Ti SUPER):** the page built with
`build.ps1` and the 3D scene showed in the browser. Orbit, zoom and the
Solid/Wire/Both buttons also work. Not yet confirmed: speed, or which browser
(Chrome vs Edge).

**Not verified:** macOS, Safari/WKWebView, WebView2 inside Tauri, or speed.

What it depends on, per platform (from the sources linked below, not tested):

| Platform | The web view Tauri uses | WebGPU there |
|---|---|---|
| Windows | WebView2 (Chromium) | Works in a desktop browser (confirmed); WebView2 itself not yet tried |
| macOS | WKWebView | Only on macOS 26 (Tahoe) and later, and a Safari 26.4 fix was needed for one reported failure |
| Linux | WebKitGTK | No sign it is supported; the sources I found are from 2023, so check the current WebKitGTK release notes |

## Path B: a native GPU surface behind a transparent web view

The window's own surface is drawn by wgpu; a transparent web view covers it;
the page leaves a see-through hole where the viewport should show. `wry`
(the library under Tauri) ships an example of exactly this.
`experiments/viewport-embed` is the same arrangement using the real renderer.

**Verified here (Linux, X11, virtual display, software GPU):**
- the wgpu viewport renders correctly in the window;
- the web UI renders on top of it;
- mouse input over the hole reaches Rust (a web view on top swallows mouse
  events, so the page forwards them as small text messages; button clicks,
  drags and the wheel all arrived).

**Not working here:** the hole showed black instead of the 3D scene, with an
opaque or transparent window, and with the WebKit rendering-mode switches I
tried. With the web view switched off, the same viewport displays fine. I do
not know whether that is a real limitation or this test machine (virtual
display, no hardware GPU, no DRI3). It needs a run on real hardware.

**Known from the sources, not tested:**
- Linux: child web views are X11 only. wry's own example refuses to start on
  Wayland. Under Wayland you would force XWayland.
- Windows: the window must be told not to paint over its child web view
  (`with_clip_children(false)`).
- I tested `wry` plus `winit` directly. I did not test Tauri itself, whose
  Linux window is built differently (GTK), so this path may be harder inside
  Tauri than the wry example suggests.

## What I could not do

Neither of your machines was reachable from this session, and I cannot run
macOS or Windows here. So the question "does it work on my platforms" is
**not answered by testing**. Please run these two and report back:

```bash
# Path A: needs the one-time setup listed in crates/modeler-web/build.sh
crates/modeler-web/build.sh serve        # then open http://localhost:8080
```
```bash
# Path B
cd experiments/viewport-embed && cargo run
```

For each, tell me: (1) do you see the 3D scene, (2) does dragging orbit it and
does the wheel zoom, (3) for Path A, which macOS version you have.

## Recommendation (to be confirmed by your results)

Make Path A the main plan and treat Path B as an optional speed-up later:

- `modeler-web` is wanted anyway for the browser/sharing build, so Path A costs
  nothing extra.
- Path B needs different tricks on every platform and is X11-only on Linux.
- Path A's real risks are the web view's WebGPU support, which is why the macOS
  version and a Linux answer matter.

## Decision (made: Tauri with Path A)

The owner chose Tauri with Path A. The options below remain the fallback if
WebGPU is missing in a platform's web view.

If WebGPU turns out to be missing in the web view on a platform you care about
(most likely Linux, or macOS older than 26), the options are:
1. Ship Electron instead of Tauri. It bundles its own Chromium, so WebGPU is
   the same everywhere, at the cost of a much larger download.
2. Keep Tauri and use Path B on the platforms where it works.
3. Accept a browser-only build on those platforms.

## Sources

- [WebGPU in WKWebView on macOS 26](https://developer.apple.com/forums/thread/770862) and [WebKit bug 299237](https://bugs.webkit.org/show_bug.cgi?id=299237)
- [WebKitGTK WebGPU request, 2023](https://bugs.webkit.org/show_bug.cgi?id=257694)
- [wry's wgpu example](https://docs.rs/crate/wry/latest/source/examples/wgpu.rs)
- [Tauri issue on WebGPU](https://github.com/tauri-apps/tauri/issues/6381)
