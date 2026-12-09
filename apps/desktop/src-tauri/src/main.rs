// Keep the console window away on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The desktop shell. It does nothing but host the web page built from
//! `crates/modeler-web/www`; all the 3D work happens in that page's
//! WebAssembly. The page does not know it is inside Tauri.

fn main() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("could not start the desktop shell");
}
