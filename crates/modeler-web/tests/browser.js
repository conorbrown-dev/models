// End-to-end check of the web page in headless Chromium: selecting, extruding,
// undo/redo, keyboard shortcuts, orbiting, saving and opening project files,
// refusing a broken file, and the autosave safety copy.
//
//   crates/modeler-web/build.sh          # build the WebAssembly first
//   node crates/modeler-web/tests/browser.js            # test www/
//   node crates/modeler-web/tests/browser.js dist/web   # test the hosted build
//
// Needs Playwright with its Chromium (`npm i -g playwright`, and NODE_PATH
// pointing at the global modules if it is installed globally). The page is
// served from www/ by a tiny built-in server. Headless Chromium cannot
// screenshot a WebGPU canvas, so pictures come from the page's own
// `snapshot()` helper. Pictures and downloads go to a temporary folder.
const { chromium } = require('playwright');
const http = require('http');
const fs = require('fs');
const os = require('os');
const path = require('path');
const assert = require('assert');

const root = path.resolve(process.argv[2] || path.join(__dirname, '..', 'www'));
const out = fs.mkdtempSync(path.join(os.tmpdir(), 'modeler-web-'));
const types = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };
const server = http.createServer((req, res) => {
  const file = path.join(root, decodeURIComponent(req.url.split('?')[0]).replace(/^\/$/, '/index.html'));
  if (!file.startsWith(root) || !fs.existsSync(file)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'content-type': types[path.extname(file)] || 'application/octet-stream' });
  fs.createReadStream(file).pipe(res);
});

const launch = async (url) => {
  // These flags give a software WebGPU that still works after frames have
  // been presented; other software-adapter flags rejected the pixel readback.
  const browser = await chromium.launch({ args: ['--enable-unsafe-webgpu', '--no-sandbox', '--enable-features=Vulkan', '--use-angle=vulkan'] });
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, acceptDownloads: true });
  const page = await context.newPage();
  page.on('console', m => { if (m.type() === 'error') console.log('console error:', m.text()); });
  page.on('pageerror', e => { console.log('page error:', e.message); process.exitCode = 1; });
  await page.goto(url);
  await page.waitForFunction(() => window.result && (window.result.ok || window.result.error), null, { timeout: 30000 });
  const result = await page.evaluate(() => window.result);
  assert.ok(result.ok, 'the page did not start: ' + JSON.stringify(result));
  return { browser, page, context };
};
const snap = async (page, name) => {
  const url = await page.evaluate(() => window.snapshot());
  fs.writeFileSync(path.join(out, name), Buffer.from(url.split(',')[1], 'base64'));
};

(async () => {
  await new Promise(r => server.listen(0, r));
  const base = 'http://localhost:' + server.address().port + '/index.html';

  // A browser with no usable WebGPU gets a plain-words explanation, not a blank page.
  {
    const bare = await chromium.launch({ args: ['--no-sandbox', '--disable-gpu', '--disable-features=Vulkan,WebGPU'] });
    const p = await bare.newPage();
    await p.goto(base);
    await p.waitForFunction(() => window.result && (window.result.ok || window.result.error), null, { timeout: 30000 });
    assert.ok(!(await p.evaluate(() => window.result.ok)), 'this browser was meant to have no WebGPU');
    await p.waitForSelector('#unsupported', { state: 'visible' });
    assert.match(await p.textContent('#unsupported'), /could not start/);
    assert.match(await p.textContent('#unsupported-why'), /WebGPU/);
    await bare.close();
  }

  const { browser, page } = await launch(base);
  const box = await page.locator('#view').boundingBox();
  const click = (x, y, o = {}) => page.mouse.click(box.x + x, box.y + y, o);
  const active = () => page.$$eval('#outline li.active', l => l.map(x => x.textContent));
  const toast = () => page.$eval('#toast', t => t.style.display === 'none' ? '' : t.textContent);
  const rows = await page.$$eval('#outline li', l => l.map(x => x.textContent));
  assert.deepStrictEqual(rows, ['cube', 'sphere', 'cylinder', 'plane']);

  // Tools with nothing selected explain themselves.
  await page.click('[data-action=bevel]');
  await page.waitForTimeout(100);
  assert.match(await toast(), /nothing is selected/);

  // Click selects an object.
  await click(372, 325);
  await page.waitForTimeout(100);
  assert.deepStrictEqual(await active(), ['cube']);
  assert.ok(await page.$eval('[data-action=undo]', b => !b.disabled), 'selection is undoable');

  // Face mode, click the top face, extrude.
  await page.click('[data-pick=face]');
  await click(372, 283);
  await page.click('[data-action=extrude]');
  await page.waitForTimeout(100);
  assert.doesNotMatch(await toast(), /extrude/, 'extrude should work: ' + await toast());
  await snap(page, 'extruded.png');
  const extruded = await page.evaluate(() => vp.project_text());
  assert.ok(extruded.includes('"faces"'));

  // Undo / redo from the keyboard.
  await page.keyboard.press('Control+z');
  const undone = await page.evaluate(() => vp.project_text());
  assert.notStrictEqual(undone, extruded);
  await page.keyboard.press('Control+Shift+z');
  assert.strictEqual(await page.evaluate(() => vp.project_text()), extruded);

  // Key shortcuts reach the editor, and the button highlight follows.
  await page.keyboard.press('e');
  assert.ok(await page.$eval('[data-pick=edge]', b => b.classList.contains('on')));
  await page.keyboard.press('m');
  assert.ok(await page.$eval('[data-tool=move]', b => b.classList.contains('on')));
  await page.keyboard.press('m');
  assert.ok(await page.$eval('[data-tool=move]', b => !b.classList.contains('on')));

  // Orbit by dragging; the picture changes.
  const before = await page.evaluate(() => window.snapshot());
  await page.mouse.move(box.x + 700, box.y + 600);
  await page.mouse.down(); await page.mouse.move(box.x + 780, box.y + 600, { steps: 4 }); await page.mouse.up();
  await page.waitForTimeout(100);
  assert.notStrictEqual(await page.evaluate(() => window.snapshot()), before);

  // Saving: no save picker here, so the page falls back to a download.
  await page.evaluate(() => { window.showSaveFilePicker = undefined; window.showOpenFilePicker = undefined; });
  const [download] = await Promise.all([page.waitForEvent('download'), page.keyboard.press('Control+s')]);
  assert.match(download.suggestedFilename(), /\.modeler$/);
  await download.saveAs(path.join(out, 'saved.modeler'));
  const saved = fs.readFileSync(path.join(out, 'saved.modeler'), 'utf8');
  assert.strictEqual(saved, extruded);

  // Change something, then open the saved file: the scene comes back.
  await page.click('[data-action=subdivide]');
  assert.notStrictEqual(await page.evaluate(() => vp.project_text()), extruded);
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.keyboard.press('Control+o')]);
  await chooser.setFiles(path.join(out, 'saved.modeler'));
  await page.waitForFunction(t => vp.project_text() === t, extruded, { timeout: 5000 });
  await page.waitForTimeout(150);
  assert.deepStrictEqual(await active(), [], 'a loaded project starts with no selection');
  assert.ok(await page.$eval('[data-action=undo]', b => b.disabled), 'and no undo history');

  // A broken file is refused with a readable message, and nothing changes.
  fs.writeFileSync(path.join(out, 'bad.modeler'), '{ nope');
  const [chooser2] = await Promise.all([page.waitForEvent('filechooser'), page.click('[data-cmd=open]')]);
  await chooser2.setFiles(path.join(out, 'bad.modeler'));
  await page.waitForTimeout(300);
  assert.match(await toast(), /Could not open.*line 1/, await toast());
  assert.strictEqual(await page.evaluate(() => vp.project_text()), extruded);

  // The safety copy: wait for an autosave, reload, restore.
  await page.click('[data-action=subdivide]');
  const changed = await page.evaluate(() => vp.project_text());
  await page.waitForTimeout(6000);
  await page.reload();
  await page.waitForFunction(() => window.result && window.result.ok, null, { timeout: 30000 });
  await page.waitForTimeout(500);
  assert.ok(await page.$eval('#restore', b => !b.hidden), 'restore button appears');
  assert.notStrictEqual(await page.evaluate(() => vp.project_text()), changed);
  await page.click('#restore');
  await page.waitForFunction(t => vp.project_text() === t, changed, { timeout: 5000 });
  console.log('all browser checks passed');
  await browser.close();
  server.close();
  console.log('pictures and files are in', out);
})().catch(e => { console.error('FAILED:', e.message); server.close(); process.exit(1); });
