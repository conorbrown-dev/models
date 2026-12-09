// Keep the console window away on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The desktop shell. It does nothing but host the web page built from
//! `crates/modeler-web/www`; all the 3D work happens in that page's
//! WebAssembly. The page's `platform.js` notices it is inside Tauri and uses
//! the two plugins below for file dialogs and reading and writing the project
//! file. Nothing else is exposed to the page.

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .run(tauri::generate_context!())
        .expect("could not start the desktop shell");
}
