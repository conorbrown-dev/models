//! GPU viewport for the modeler, built on wgpu so the same code drives
//! Vulkan, Metal and DirectX on desktop and WebGPU in the browser.
//!
//! The renderer draws into any texture you hand it. It does not create
//! windows, so a desktop window, a Tauri panel, a browser canvas or an
//! offscreen image can all use it unchanged.

pub mod camera;
pub mod demo;
pub mod editor;
#[cfg(not(target_arch = "wasm32"))]
pub mod offscreen;
pub mod renderer;

pub use camera::OrbitCamera;
pub use editor::{Action, Button, Editor, Modifiers, OutlineRow};
#[cfg(not(target_arch = "wasm32"))]
pub use offscreen::{HeadlessGpu, OFFSCREEN_FORMAT};
pub use renderer::{DisplayMode, OverlayLine, Renderer, ViewportSettings};
