// End-to-end check of the web page in headless Chromium: selecting, extruding,
// bevelling a face, undo/redo, keyboard shortcuts and the drag tool buttons,
// adding shapes,
// orbiting, saving and opening project files, refusing a broken file, and the
// autosave safety copy.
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
  // Confirmation boxes are recorded and accepted, unless a check says to refuse.
  const asked = []; let refuse = false;
  let leaving = 'accept'; const leaveLog = [];
  page.on('dialog', d => {
    if (d.type() === 'confirm') { asked.push(d.message()); refuse ? d.dismiss() : d.accept(); }
    else if (d.type() === 'beforeunload') { leaveLog.push(d.type()); leaving === 'stay' ? d.dismiss() : d.accept(); }
  });
  const title = () => page.title();
  const click = (x, y, o = {}) => page.mouse.click(box.x + x, box.y + y, o);
  const active = () => page.$$eval('#outline li.active', l => l.map(x => x.textContent));
  const toast = () => page.$eval('#toast', t => t.style.display === 'none' ? '' : t.textContent);
  const rows = await page.$$eval('#outline li', l => l.map(x => x.textContent));
  assert.deepStrictEqual(rows, ['cube', 'sphere', 'cylinder', 'plane']);

  // Tools with nothing selected explain themselves.
  await page.click('[data-action=bevel]');
  await page.waitForTimeout(100);
  assert.match(await toast(), /nothing is selected/);

  // Typed bevel numbers: applied on Enter or when leaving the box.
  const state = () => page.evaluate(() => vp.state());
  await page.fill('#bevel-width', '0.4');
  await page.press('#bevel-width', 'Enter');
  assert.ok(Math.abs((await state()).bevel_width - 0.4) < 1e-6, 'typed width is used');
  await page.fill('#bevel-segments', '5');
  await page.press('#bevel-segments', 'Tab');
  assert.strictEqual((await state()).bevel_segments, 5, 'typed segments are used');
  await page.fill('#extrude-distance', '1.25');
  await page.press('#extrude-distance', 'Enter');
  assert.ok(Math.abs((await state()).extrude_distance - 1.25) < 1e-6, 'typed extrude distance is used');
  await page.fill('#loop-cuts', '3');
  await page.press('#loop-cuts', 'Tab');
  assert.strictEqual((await state()).loop_cuts, 3, 'typed loop cuts are used');
  // Letters typed into a box are not shortcuts for the editor.
  const pickBefore = (await state()).pick;
  await page.focus('#bevel-width');
  await page.keyboard.press('e');
  await page.keyboard.press('f');
  assert.strictEqual((await state()).pick, pickBefore, 'typing in a box does not switch modes');
  await page.press('#bevel-width', 'Escape');
  // Nonsense is explained and changes nothing; the box shows the real value again.
  for (const [box, bad, what] of [['#bevel-width', '-1', /positive/], ['#bevel-width', '0', /positive/],
                                  ['#bevel-segments', '0', /whole number/], ['#bevel-segments', '2.5', /whole number/],
                                  ['#bevel-segments', '99', /whole number/],
                                  ['#extrude-distance', '0', /positive/], ['#extrude-distance', '-2', /positive/],
                                  ['#loop-cuts', '0', /whole number/], ['#loop-cuts', '1.5', /whole number/],
                                  ['#loop-cuts', '33', /whole number/]]) {
    await page.fill(box, bad);
    await page.press(box, 'Enter');
    assert.match(await toast(), what, `${box}=${bad} explains itself`);
    const s = await state();
    assert.ok(Math.abs(s.bevel_width - 0.4) < 1e-6 && s.bevel_segments === 5 &&
              Math.abs(s.extrude_distance - 1.25) < 1e-6 && s.loop_cuts === 3, `${box}=${bad} changes nothing`);
    await page.waitForTimeout(1400);
    const real = { '#bevel-width': 0.4, '#bevel-segments': 5, '#extrude-distance': 1.25, '#loop-cuts': 3 }[box];
    assert.strictEqual(await page.$eval(box, b => b.value), String(real), 'box shows the real value again');
  }
  await page.keyboard.press('Escape');

  assert.strictEqual(await title(), 'untitled.modeler - Modeler', 'a fresh scene is clean');

  // Click selects an object.
  await click(372, 325);
  await page.waitForTimeout(100);
  assert.deepStrictEqual(await active(), ['cube']);
  assert.ok(await page.$eval('[data-action=undo]', b => !b.disabled), 'selection is undoable');
  assert.strictEqual(await title(), 'untitled.modeler - Modeler', 'selecting is not an unsaved change');

  // Face mode, click the top face, extrude.
  await page.click('[data-pick=face]');
  await click(372, 283);
  await page.click('[data-action=extrude]');
  await page.waitForTimeout(100);
  assert.doesNotMatch(await toast(), /extrude/, 'extrude should work: ' + await toast());
  await snap(page, 'extruded.png');
  assert.strictEqual(await title(), '\u2022 untitled.modeler - Modeler', 'extruding is an unsaved change');
  const extruded = await page.evaluate(() => vp.project_text());
  assert.ok(extruded.includes('"faces"'));

  // Undo / redo from the keyboard.
  await page.keyboard.press('Control+z');
  await page.waitForTimeout(100);
  assert.strictEqual(await title(), 'untitled.modeler - Modeler', 'undo back to the start is clean again');
  const undone = await page.evaluate(() => vp.project_text());
  assert.notStrictEqual(undone, extruded);
  await page.keyboard.press('Control+Shift+z');
  assert.strictEqual(await page.evaluate(() => vp.project_text()), extruded);
  await page.waitForTimeout(100);
  assert.strictEqual(await title(), '\u2022 untitled.modeler - Modeler');

  // B with the face still selected bevels its rim (it used to say "no faces
  // selected"); undo takes it back.
  await page.keyboard.press('b');
  await page.waitForTimeout(100);
  assert.doesNotMatch(await toast(), /bevel/, 'face bevel should work: ' + await toast());
  assert.notStrictEqual(await page.evaluate(() => vp.project_text()), extruded);
  await page.keyboard.press('Control+z');
  assert.strictEqual(await page.evaluate(() => vp.project_text()), extruded);

  // Closing the tab with unsaved work asks first; the page survives a "stay".
  leaving = 'stay';
  await page.close({ runBeforeUnload: true });
  for (let i = 0; i < 50 && !leaveLog.length; i++) await new Promise(r => setTimeout(r, 50));
  assert.deepStrictEqual(leaveLog, ['beforeunload']);
  assert.ok(!page.isClosed(), 'dismissing the prompt keeps the page');
  leaving = 'accept';

  // Key shortcuts reach the editor, and the button highlight follows.
  await page.keyboard.press('e');
  assert.ok(await page.$eval('[data-pick=edge]', b => b.classList.contains('on')));
  await page.keyboard.press('m');
  assert.ok(await page.$eval('[data-tool=move]', b => b.classList.contains('on')));
  await page.keyboard.press('m');
  assert.ok(await page.$eval('[data-tool=move]', b => !b.classList.contains('on')));
  await page.keyboard.press('d');
  assert.ok(await page.$eval('[data-tool=extrude]', b => b.classList.contains('on')));
  await page.click('[data-tool=bevel]');
  assert.ok(await page.$eval('[data-tool=bevel]', b => b.classList.contains('on')));
  assert.ok(await page.$eval('[data-tool=extrude]', b => !b.classList.contains('on')));
  await page.keyboard.press('w');
  assert.ok(await page.$eval('[data-tool=bevel]', b => !b.classList.contains('on')));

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
  await page.waitForTimeout(150);
  assert.strictEqual(await title(), 'untitled.modeler - Modeler', 'saving makes it clean');
  assert.ok(await page.$eval('#restore', b => b.hidden), 'no stale autosave offered after saving');

  // Change something. Opening a file now asks first; refusing keeps the work.
  await page.click('[data-action=subdivide]');
  const changedAgain = await page.evaluate(() => vp.project_text());
  refuse = true;
  await page.click('[data-cmd=open]');
  await page.waitForTimeout(300);
  assert.strictEqual(asked.length, 1, 'asked before discarding');
  assert.match(asked[0], /unsaved/i);
  assert.strictEqual(await page.evaluate(() => vp.project_text()), changedAgain, 'refusing keeps the changes');
  refuse = false;
  // Agreeing goes ahead: open the saved file and the scene comes back.
  assert.notStrictEqual(await page.evaluate(() => vp.project_text()), extruded);
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.keyboard.press('Control+o')]);
  await chooser.setFiles(path.join(out, 'saved.modeler'));
  await page.waitForFunction(t => vp.project_text() === t, extruded, { timeout: 5000 });
  await page.waitForTimeout(150);
  assert.deepStrictEqual(await active(), [], 'a loaded project starts with no selection');
  assert.ok(await page.$eval('[data-action=undo]', b => b.disabled), 'and no undo history');
  assert.strictEqual(await title(), 'saved.modeler - Modeler', 'and it is clean');

  // A broken file is refused with a readable message, and nothing changes.
  fs.writeFileSync(path.join(out, 'bad.modeler'), '{ nope');
  const [chooser2] = await Promise.all([page.waitForEvent('filechooser'), page.click('[data-cmd=open]')]);
  await chooser2.setFiles(path.join(out, 'bad.modeler'));
  await page.waitForTimeout(300);
  assert.match(await toast(), /Could not open.*line 1/, await toast());
  assert.strictEqual(await page.evaluate(() => vp.project_text()), extruded);

  // The safety copy: wait for an autosave, reload, restore.
  await page.click('#outline li:nth-child(1)');
  await page.click('[data-action=subdivide]');
  const changed = await page.evaluate(() => vp.project_text());
  await page.waitForTimeout(6000);
  await page.reload();
  await page.waitForFunction(() => window.result && window.result.ok, null, { timeout: 30000 });
  await page.waitForTimeout(500);
  assert.ok(await page.$eval('#restore', b => !b.hidden), 'restore button appears');
  assert.notStrictEqual(await page.evaluate(() => vp.project_text()), changed);
  assert.strictEqual(await title(), 'untitled.modeler - Modeler');
  await page.click('#restore');
  await page.waitForFunction(t => vp.project_text() === t, changed, { timeout: 5000 });
  await page.waitForTimeout(150);
  assert.strictEqual(await title(), '\u2022 recovered.modeler - Modeler', 'restored work is unsaved until saved');
  // Importing a model: a .gltf whose data is in a separate .bin file.
  const imp = await page.evaluate(() => {
    const bin = new Uint8Array(42);
    new Float32Array(bin.buffer, 0, 9).set([0, 0, 0, 1, 0, 0, 0, 1, 0]);
    new Uint16Array(bin.buffer, 36, 3).set([0, 1, 2]);
    const gltf = JSON.stringify({
      asset: { version: '2.0' }, nodes: [{ name: 'tri', mesh: 0 }],
      meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1 }] }],
      accessors: [{ bufferView: 0, componentType: 5126, count: 3, type: 'VEC3' },
                  { bufferView: 1, componentType: 5123, count: 3, type: 'SCALAR' }],
      bufferViews: [{ buffer: 0, byteLength: 36 }, { buffer: 0, byteOffset: 36, byteLength: 6 }],
      buffers: [{ byteLength: 42, uri: 'tri.bin' }],
    });
    const enc = new TextEncoder().encode(gltf);
    let missing = '';
    try { vp.import_model('tri.gltf', enc); } catch (e) { missing = String(e); }
    const before = vp.project_text();
    vp.import_resource('tri.bin', bin);
    const said = vp.import_model('tri.gltf', enc);
    let fbx = '';
    try { vp.import_model('x.fbx', new Uint8Array(4)); } catch (e) { fbx = String(e); }
    return { missing, said, fbx, grew: vp.project_text() !== before && vp.project_text().includes('"tri"') };
  });
  assert.ok(imp.missing.includes('tri.bin'), 'a missing .bin is named: ' + imp.missing);
  assert.ok(imp.said.includes('1 mesh'), imp.said);
  assert.ok(imp.grew, 'the model is in the project');
  assert.ok(imp.fbx.includes('FBX'), imp.fbx);
  // Adding shapes: an Add button or A adds a selected object, one undo step each.
  await page.click('[data-action=add_sphere]');
  await page.waitForTimeout(100);
  assert.deepStrictEqual(await active(), ['sphere 2'], 'the new sphere is selected');
  await page.keyboard.press('a');
  await page.waitForTimeout(100);
  assert.deepStrictEqual(await active(), ['sphere 3'], 'A adds another of the same');
  await page.keyboard.press('Control+z');
  await page.waitForTimeout(100);
  const added = await page.$$eval('#outline li', l => l.map(x => x.textContent));
  assert.ok(added.includes('sphere 2') && !added.includes('sphere 3'), 'one undo takes one away: ' + added);
  // Once saved, closing the tab asks nothing.
  const promptsBefore = leaveLog.length;
  await page.evaluate(() => { window.showSaveFilePicker = undefined; });
  const [dl] = await Promise.all([page.waitForEvent('download'), page.keyboard.press('Control+s')]);
  await dl.path();
  await page.waitForTimeout(200);
  assert.strictEqual(await title(), 'recovered.modeler - Modeler');
  await page.close({ runBeforeUnload: true });
  for (let i = 0; i < 50 && !page.isClosed(); i++) await new Promise(r => setTimeout(r, 50));
  assert.strictEqual(leaveLog.length, promptsBefore, 'no prompt when everything is saved');
  assert.ok(page.isClosed(), 'and the page closes');
  console.log('all browser checks passed');
  await browser.close();
  server.close();
  console.log('pictures and files are in', out);
})().catch(e => { console.error('FAILED:', e.message); server.close(); process.exit(1); });
