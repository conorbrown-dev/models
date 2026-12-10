# Hosting the web version

`crates/modeler-web/dist.sh` (Mac/Linux) or `crates\modeler-web\dist.ps1`
(Windows) builds the whole editor into **`dist/web/`**: six plain files, about
0.9 MB (about 0.26 MB as downloaded, compressed). Nothing runs on a server, so
any static host works.

```bash
crates/modeler-web/dist.sh          # build dist/web
crates/modeler-web/dist.sh serve    # build, then try it at http://localhost:8080
```

| File | What it is |
|---|---|
| `index.html`, `app.js`, `platform.js` | the page: toolbar, outliner, files |
| `pkg/modeler_web.js`, `pkg/modeler_web_bg.wasm` | the editor and renderer, compiled to WebAssembly |
| `build.json` | which commit and time this was built from, for bug reports |
| `_headers` | caching and safety headers (see below) |

## Putting it online

Upload the *contents* of `dist/web` to the host. For example:

- **Cloudflare Pages / Netlify:** create a site, drag the folder in (or point
  the CLI at it). Both read `_headers` automatically.
- **GitHub Pages:** publish the folder's contents to the Pages branch.
- **Anything else** (S3 and a CDN, your own server): copy the files and make
  sure `.wasm` is served as `application/wasm` and the site is on **HTTPS**.

Requirements and behaviour:

- **HTTPS is required.** Browsers only offer WebGPU on secure pages
  (`localhost` also counts, which is why local testing works).
- **Updates:** files keep their names, so `_headers` sets `Cache-Control:
  no-cache`. Browsers ask the server each time and get a cheap "not modified"
  reply if nothing changed, so visitors never see a stale mix of old and new
  files. A host that ignores `_headers` should be given the same rule.
- **No user data leaves the browser.** Projects are opened and saved on the
  visitor's own computer. The safety copy lives in that browser's storage, per
  site address, and clearing site data removes it.
- **Browsers:** current Chrome and Edge, and Safari 26 or later. Others see a
  plain-words explanation instead of the 3D view (checked by the browser test).

## Checking a build

```bash
node crates/modeler-web/tests/browser.js dist/web
```

serves only that folder and runs the same end-to-end checks as for development
(select, extrude, undo, save, open, autosave, and the "no WebGPU" message), so
a file missing from the folder is caught.
