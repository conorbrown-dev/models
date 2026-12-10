// The only place the page touches things outside the page: files and storage.
//
// The rest of the page (app.js) calls these functions and never looks at
// Tauri or at the browser's file APIs directly. There is one version for a
// plain browser and one for the Tauri desktop window; `platform` is whichever
// fits. A new shell (Electron, say) means writing one more version here.
//
// Every platform offers the same calls:
//   kind                       "browser" or "tauri"
//   openProject()              -> { name, text } or null if the person cancelled
//   saveProject(text, name)    -> { name } or null if cancelled; asks where to save
//   saveProjectAgain(text)     -> { name } or null; saves to the same place if
//                                 it knows it, otherwise asks like saveProject
//   forgetFile()               the next save asks where again (after a new/open)
//   autosave(text), loadAutosave(), clearAutosave()
//                              a safety copy kept inside the browser/app
//   confirmDiscard(message)    -> true if the person agrees to throw work away
//   guardClose(isDirty)        warn before the window or tab closes while
//                              isDirty() is true

const EXTENSION = "modeler";
const FILTERS = [{ name: "Modeler project", extensions: [EXTENSION] }];

// ---- the safety copy: IndexedDB, so a big scene is not limited to the few
// megabytes localStorage allows. Works the same in a browser and in Tauri.
function db() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open("modeler", 1);
    req.onupgradeneeded = () => req.result.createObjectStore("kv");
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}
async function kv(mode, run) {
  const d = await db();
  return new Promise((resolve, reject) => {
    const tx = d.transaction("kv", mode);
    const out = run(tx.objectStore("kv"));
    tx.oncomplete = () => { d.close(); resolve(out && out.result); };
    tx.onerror = () => { d.close(); reject(tx.error); };
  });
}
const autosaveCalls = {
  autosave: (text) => kv("readwrite", s => s.put({ text, time: Date.now() }, "autosave")),
  loadAutosave: () => kv("readonly", s => s.get("autosave")).then(v => v || null),
  clearAutosave: () => kv("readwrite", s => s.delete("autosave")),
};

function withExtension(name) {
  return name.toLowerCase().endsWith("." + EXTENSION) ? name : name + "." + EXTENSION;
}

// ---- a plain browser
function browserPlatform() {
  let handle = null; // a file we can write back to (Chromium's file picker)

  const pickWithInput = () => new Promise(resolve => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "." + EXTENSION + ",application/json";
    input.onchange = async () => {
      const file = input.files[0];
      resolve(file ? { name: file.name, text: await file.text() } : null);
    };
    // No event fires when the dialog is cancelled in browsers without
    // showOpenFilePicker; the promise simply stays unresolved, which is fine.
    input.click();
  });

  const download = (text, name) => {
    const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
    const a = document.createElement("a");
    a.href = url; a.download = name; a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  return {
    kind: "browser",
    async openProject() {
      if (!window.showOpenFilePicker) { handle = null; return pickWithInput(); }
      try {
        const [h] = await window.showOpenFilePicker({
          types: [{ description: "Modeler project", accept: { "application/json": ["." + EXTENSION] } }],
        });
        const file = await h.getFile();
        handle = h;
        return { name: file.name, text: await file.text() };
      } catch (e) {
        if (e.name === "AbortError") return null;
        throw e;
      }
    },
    async saveProject(text, name = "untitled") {
      name = withExtension(name);
      if (!window.showSaveFilePicker) { download(text, name); return { name }; }
      try {
        const h = await window.showSaveFilePicker({
          suggestedName: name,
          types: [{ description: "Modeler project", accept: { "application/json": ["." + EXTENSION] } }],
        });
        const w = await h.createWritable();
        await w.write(text);
        await w.close();
        handle = h;
        return { name: h.name };
      } catch (e) {
        if (e.name === "AbortError") return null;
        throw e;
      }
    },
    async saveProjectAgain(text, name) {
      if (!handle) return this.saveProject(text, name);
      const w = await handle.createWritable();
      await w.write(text);
      await w.close();
      return { name: handle.name };
    },
    forgetFile() { handle = null; },
    async confirmDiscard(message) { return window.confirm(message); },
    guardClose(isDirty) {
      // The browser shows its own fixed wording; the text cannot be changed.
      window.addEventListener("beforeunload", e => {
        if (isDirty()) { e.preventDefault(); e.returnValue = ""; }
      });
    },
    ...autosaveCalls,
  };
}

// ---- the Tauri desktop window. Tauri puts its API on window.__TAURI__
// (tauri.conf.json: "withGlobalTauri"), so this file needs no build step.
function tauriPlatform() {
  const { dialog, fs } = window.__TAURI__;
  let path = null;
  const baseName = p => p.split(/[\\/]/).pop();
  return {
    kind: "tauri",
    async openProject() {
      const picked = await dialog.open({ multiple: false, filters: FILTERS });
      if (!picked) return null;
      const text = await fs.readTextFile(picked);
      path = picked;
      return { name: baseName(picked), text };
    },
    async saveProject(text, name = "untitled") {
      const picked = await dialog.save({ defaultPath: withExtension(name), filters: FILTERS });
      if (!picked) return null;
      await fs.writeTextFile(picked, text);
      path = picked;
      return { name: baseName(picked) };
    },
    async saveProjectAgain(text, name) {
      if (!path) return this.saveProject(text, name);
      await fs.writeTextFile(path, text);
      return { name: baseName(path) };
    },
    forgetFile() { path = null; },
    confirmDiscard(message) {
      return dialog.confirm(message, { title: "Unsaved changes", kind: "warning", okLabel: "Discard", cancelLabel: "Cancel" });
    },
    guardClose(isDirty) {
      // Closing the window does not fire beforeunload in Tauri, so ask here.
      window.__TAURI__.window.getCurrentWindow().onCloseRequested(async event => {
        if (isDirty() && !(await this.confirmDiscard("You have unsaved changes. Close without saving?"))) {
          event.preventDefault();
        }
      });
    },
    ...autosaveCalls,
  };
}

export const platform = window.__TAURI__?.dialog && window.__TAURI__?.fs
  ? tauriPlatform()
  : browserPlatform();
