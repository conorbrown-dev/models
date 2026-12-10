// The page: wires the toolbar, outliner and canvas to the editor.
//
// All editing behaviour lives in Rust (modeler_render::editor, compiled to
// WebAssembly as `Viewport`); this file only forwards input and shows state.
// Files and storage go through platform.js, so this file works unchanged in
// a browser and in the Tauri desktop window.
import init, { Viewport } from "./pkg/modeler_web.js";
import { platform } from "./platform.js";

const $ = id => document.getElementById(id);
const status = $("status");
const canvas = $("view");
const toast = $("toast");
window.result = { ok: false, error: null, hasWebGPU: !!navigator.gpu };

function fit() {
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.max(1, Math.floor(canvas.clientWidth * dpr));
  canvas.height = Math.max(1, Math.floor(canvas.clientHeight * dpr));
}

let toastTimer = 0;
function say(text, kind = "error") {
  toast.textContent = text;
  toast.className = kind;
  toast.style.display = "block";
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (toast.style.display = "none"), 4500);
}

try {
  if (!navigator.gpu) throw new Error("this browser has no WebGPU (navigator.gpu is missing)");
  await init();
  fit();
  const vp = await Viewport.create(canvas);
  window.vp = vp; // for automated checks and the browser console
  window.result = { ok: true, adapter: vp.adapter_name(), hasWebGPU: true };

  // ---- the file the person is working on
  let fileName = "untitled.modeler";
  let titleShown = "";
  const showTitle = () => {
    const t = (vp.is_dirty() ? "\u2022 " : "") + fileName + " - Modeler";
    if (t !== titleShown) document.title = titleShown = t;
  };
  const setName = name => { fileName = name; showTitle(); };
  setName(fileName);

  // ---- showing the editor's state
  let outlineKey = "";
  function refresh() {
    const msg = vp.take_message();
    if (msg) say(msg);
    const rows = vp.outline();
    const key = JSON.stringify(rows);
    if (key !== outlineKey) {
      outlineKey = key;
      const ul = $("outline");
      ul.replaceChildren(...rows.map(r => {
        const li = document.createElement("li");
        li.textContent = r.name;
        li.style.paddingLeft = 6 + r.depth * 14 + "px";
        li.className = r.active ? "active" : r.selected ? "selected" : "";
        li.onclick = e => vp.select_object(r.id, e.ctrlKey || e.metaKey ? "toggle" : e.shiftKey ? "add" : "replace") || refresh();
        return li;
      }));
    }
    const s = vp.state();
    for (const b of document.querySelectorAll("[data-pick]")) b.classList.toggle("on", b.dataset.pick === s.pick);
    for (const b of document.querySelectorAll("[data-tool]")) b.classList.toggle("on", b.dataset.tool === s.tool);
    for (const b of document.querySelectorAll("[data-display]")) b.classList.toggle("on", b.dataset.display === s.display);
    for (const b of document.querySelectorAll("[data-flag]")) b.classList.toggle("on", !!s[b.dataset.flag]);
    document.querySelector('[data-action="undo"]').disabled = !s.can_undo;
    document.querySelector('[data-action="redo"]').disabled = !s.can_redo;
    // Do not overwrite what is being typed.
    if (document.activeElement !== $("extrude-distance")) $("extrude-distance").value = s.extrude_distance;
    if (document.activeElement !== $("loop-cuts")) $("loop-cuts").value = s.loop_cuts;
    if (document.activeElement !== $("bevel-width")) $("bevel-width").value = s.bevel_width;
    if (document.activeElement !== $("bevel-segments")) $("bevel-segments").value = s.bevel_segments;
    $("orientation").textContent = "Axes: " + s.orientation;
    showTitle();
    status.textContent = vp.status() + "  |  " + vp.adapter_name();
  }
  let refreshQueued = false;
  const queueRefresh = () => {
    if (refreshQueued) return;
    refreshQueued = true;
    requestAnimationFrame(() => { refreshQueued = false; refresh(); });
  };

  // ---- files
  const okToDiscard = async () =>
    !vp.is_dirty() || platform.confirmDiscard("You have unsaved changes. Discard them?");
  async function openProject() {
    try {
      if (!(await okToDiscard())) return;
      const picked = await platform.openProject();
      if (!picked) return;
      vp.load_project_text(picked.text);
      setName(picked.name);
      say("Opened " + picked.name, "info");
    } catch (e) { say("Could not open: " + e); }
    queueRefresh();
  }
  // Import one model (plus any files picked with it) into the scene.
  async function importModel() {
    try {
      const files = await platform.openModels();
      if (!files) return;
      const [model, ...rest] = files;
      for (const f of rest) vp.import_resource(f.name, f.bytes);
      say(vp.import_model(model.name, model.bytes), "info");
    } catch (e) { say("Could not import: " + e); }
    queueRefresh();
  }
  async function saveProject(again) {
    try {
      const text = vp.project_text();
      const done = again ? await platform.saveProjectAgain(text, fileName)
                         : await platform.saveProject(text, fileName);
      if (done) {
        vp.mark_saved();
        setName(done.name);
        say("Saved " + done.name, "info");
        // The file is now the safe copy; an older autosave would only confuse.
        lastAutosave = text;
        platform.clearAutosave().catch(() => {});
        $("restore").hidden = true;
        queueRefresh();
      }
    } catch (e) { say("Could not save: " + e); }
  }
  const commands = {
    open: openProject,
    import: importModel,
    save: () => saveProject(true),
    saveas: () => saveProject(false),
    restore: async () => {
      const a = await platform.loadAutosave();
      if (!a) return;
      try {
        if (!(await okToDiscard())) return;
        vp.load_project_text(a.text);
        vp.mark_modified(); // it exists only in memory until it is saved
        platform.forgetFile();
        setName("recovered.modeler");
      }
      catch (e) { say("Could not restore: " + e); }
      $("restore").hidden = true;
      queueRefresh();
    },
  };

  platform.guardClose(() => vp.is_dirty());

  // ---- the safety copy
  let lastAutosave = null;
  setInterval(async () => {
    if (!vp.is_dirty()) return; // nothing unsaved: nothing to keep
    try {
      const text = vp.project_text();
      if (text !== lastAutosave) { await platform.autosave(text); lastAutosave = text; }
    } catch (e) { console.warn("autosave failed", e); }
  }, 5000);
  platform.loadAutosave().then(a => {
    if (a) {
      $("restore").hidden = false;
      $("restore").title = "Unsaved work from " + new Date(a.time).toLocaleString();
    }
  }).catch(() => {});

  // ---- toolbar
  for (const b of document.querySelectorAll("button[data-action]"))
    b.onclick = () => { vp.action(b.dataset.action); refresh(); canvas.focus(); };
  for (const b of document.querySelectorAll("button[data-cmd]"))
    b.onclick = () => commands[b.dataset.cmd]();

  // ---- typed numbers
  // A number is applied when the box is left or Enter is pressed. A bad one is
  // explained and the box goes back to what the editor really uses.
  const typed = (id, apply) => {
    const box = $(id);
    const commit = () => {
      try {
        apply(box.value.trim() === "" ? NaN : Number(box.value));
        box.classList.remove("bad");
      } catch (err) {
        say(String(err));
        box.classList.add("bad");
        setTimeout(() => { box.classList.remove("bad"); box.blur(); refresh(); }, 1200);
        return;
      }
      refresh();
    };
    box.addEventListener("change", commit);
    box.addEventListener("keydown", e => {
      if (e.key === "Enter") { commit(); canvas.focus(); }
      else if (e.key === "Escape") { box.blur(); refresh(); canvas.focus(); }
    });
  };
  typed("extrude-distance", v => vp.set_extrude_distance(v));
  typed("loop-cuts", v => vp.set_loop_cuts(v));
  typed("bevel-width", v => vp.set_bevel_width(v));
  typed("bevel-segments", v => vp.set_bevel_segments(v));

  // ---- keyboard
  window.addEventListener("keydown", e => {
    if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
    const ctrl = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();
    if (ctrl && k === "s") { e.preventDefault(); commands[e.shiftKey ? "saveas" : "save"](); return; }
    if (ctrl && k === "o") { e.preventDefault(); commands.open(); return; }
    if (ctrl && k === "i") { e.preventDefault(); commands.import(); return; }
    if (e.altKey) return;
    if (vp.key(e.key, e.shiftKey, ctrl)) { e.preventDefault(); refresh(); }
  });

  // ---- pointer
  const at = e => {
    const r = canvas.getBoundingClientRect();
    return [(e.clientX - r.left) * canvas.width / r.width, (e.clientY - r.top) * canvas.height / r.height];
  };
  canvas.addEventListener("pointerdown", e => {
    // Without this the browser starts selecting page text as you drag.
    e.preventDefault();
    canvas.setPointerCapture(e.pointerId);
    canvas.focus();
    vp.pointer_down(...at(e), e.button);
    queueRefresh();
  });
  canvas.addEventListener("pointermove", e => {
    vp.pointer_move(...at(e), e.shiftKey, e.ctrlKey || e.metaKey);
    queueRefresh();
  });
  canvas.addEventListener("pointerup", e => {
    vp.pointer_up(...at(e), e.button, e.shiftKey, e.ctrlKey || e.metaKey);
    queueRefresh();
  });
  canvas.addEventListener("contextmenu", e => e.preventDefault());
  canvas.addEventListener("mousedown", e => e.preventDefault());
  canvas.addEventListener("selectstart", e => e.preventDefault());
  canvas.addEventListener("dragstart", e => e.preventDefault());
  canvas.addEventListener("wheel", e => {
    e.preventDefault();
    vp.wheel(e.deltaMode === 1 ? -e.deltaY : -e.deltaY / 100);
  }, { passive: false });

  // ---- drawing
  window.snapshot = async () => {
    // Hold the render loop while the copy is read back: some GPU drivers
    // reject the read if frames are submitted meanwhile.
    paused = true;
    let px;
    try {
      const snapshot = vp.begin_snapshot(); // keep it alive until the pixels arrive
      px = await snapshot.pixels();
      snapshot.free();
    } finally { paused = false; }
    const c2 = document.createElement("canvas");
    c2.width = canvas.width; c2.height = canvas.height;
    c2.getContext("2d").putImageData(new ImageData(new Uint8ClampedArray(px), canvas.width, canvas.height), 0, 0);
    return c2.toDataURL("image/png");
  };
  let paused = false;
  window.setPaused = p => { paused = p; }; // for automated checks
  const frame = () => { if (!paused) vp.render(); requestAnimationFrame(frame); };
  // ?noloop skips the animation loop (used by automated checks).
  if (!location.search.includes("noloop")) requestAnimationFrame(frame);
  new ResizeObserver(() => { fit(); vp.resize(canvas.width, canvas.height); }).observe(canvas);
  refresh();
} catch (e) {
  window.result = { ok: false, error: String(e), hasWebGPU: !!navigator.gpu };
  // The browser/web view name helps when reporting which platforms work.
  status.textContent = "failed: " + e + "  [" + platform.kind + "; " + navigator.userAgent + "]";
  // Say it in plain words over the empty view, for visitors who are not developers.
  $("unsupported-why").textContent = navigator.gpu
    ? "Your browser has WebGPU, but it could not be started on this computer."
    : "This browser does not offer WebGPU.";
  $("unsupported-detail").textContent = String(e) + " [" + platform.kind + "; " + navigator.userAgent + "]";
  $("unsupported").style.display = "flex";
}
