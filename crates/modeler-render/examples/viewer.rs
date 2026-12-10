//! A native window showing the demo scene.
//!
//!   left-drag or middle-drag   orbit       right-drag, or shift + drag   pan
//!   scroll wheel               zoom        1 / 2 / 3   solid, wireframe, both
//!   click                      select      shift/ctrl + click   add / toggle
//!   Ctrl+Z / Ctrl+Shift+Z     undo / redo
//!   Ctrl+S / Ctrl+O           save / reopen the project file (viewer [file])
//!   O / V / E / F              pick objects / points / edges / faces
//!   B / N                      bevel selected edges (points in point mode, face rims in face mode) / cycle bevel roundness (1, 2, 4, 8)
//!   P                          handle directions: world, the object's own, or the screen
//!   H                          frame all   G           toggle grid
//!   M / R / C                  move / rotate / scale handles (press again to hide);
//!                              drag a handle, Ctrl snaps, Esc cancels
//!   D / W                      extrude / bevel drag tools: drag the handle on the
//!                              selection to set the distance or width live
//!   A                          add a cube near the middle of the view, selected
//!
//!   The viewer has no text boxes, so exact bevel numbers are given at start:
//!     viewer [file] [--bevel-width 0.4] [--bevel-segments 5]
//!            [--extrude-distance 1.5] [--loop-cuts 3]
//!
//!     cargo run -p modeler-render --example viewer

use modeler_render::{demo::demo_scene, Button, Editor, Modifiers, Renderer};
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

struct Gfx {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
}

/// A thin window around the shared [`Editor`]: it turns winit events into
/// editor calls and draws what the editor says. The behaviour itself lives in
/// `modeler_render::editor`, which the web page uses too.
struct App {
    gfx: Option<Gfx>,
    editor: Editor,
    modifiers: ModifiersState,
    cursor: (f64, f64),
    /// Set after a warning about unsaved changes: doing the same thing again
    /// goes ahead.
    warned: bool,
    /// The project file this scene was loaded from or last saved to.
    file: std::path::PathBuf,
}

impl App {
    fn new() -> Self {
        Self {
            gfx: None,
            editor: Editor::new(demo_scene()),
            modifiers: ModifiersState::empty(),
            cursor: (0.0, 0.0),
            warned: false,
            file: std::path::PathBuf::from("untitled.modeler"),
        }
    }

    fn mods(&self) -> Modifiers {
        Modifiers {
            shift: self.modifiers.shift_key(),
            ctrl: self.modifiers.control_key() || self.modifiers.super_key(),
        }
    }

    fn init_graphics(&mut self, event_loop: &ActiveEventLoop) {
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("modeler viewport")
                        .with_inner_size(PhysicalSize::new(1280, 800)),
                )
                .expect("could not create a window"),
        );
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance
            .create_surface(window.clone())
            .expect("could not create a drawing surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("no suitable graphics adapter");
        let info = adapter.get_info();
        println!("adapter: {} ({:?})", info.name, info.backend);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("could not open the graphics device");

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .expect("surface is not supported by this adapter");
        // Prefer an sRGB format so the shader's linear colours come out right.
        let caps = surface.get_capabilities(&adapter);
        if let Some(f) = caps.formats.iter().find(|f| f.add_srgb_suffix() == **f) {
            config.format = *f;
        }
        surface.configure(&device, &config);

        let mut renderer = Renderer::new(device.clone(), queue.clone(), config.format);
        renderer.set_scene(self.editor.scene());
        self.editor.resize(config.width, config.height);
        self.gfx = Some(Gfx {
            window,
            surface,
            config,
            device,
            queue,
            renderer,
        });
    }

    fn draw(&mut self) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        use wgpu::CurrentSurfaceTexture as T;
        let frame = match gfx.surface.get_current_texture() {
            T::Success(f) => f,
            T::Suboptimal(f) => {
                gfx.surface.configure(&gfx.device, &gfx.config);
                f
            }
            T::Outdated | T::Lost => {
                gfx.surface.configure(&gfx.device, &gfx.config);
                return;
            }
            // Minimised, or just not ready this time: skip the frame.
            _ => return,
        };
        let view = frame.texture.create_view(&Default::default());
        let size = (gfx.config.width, gfx.config.height);
        let camera = self.editor.camera().clone();
        gfx.renderer
            .render(&view, size, &camera, self.editor.frame_settings());
        gfx.window.pre_present_notify();
        gfx.queue.present(frame);
    }

    /// After any input: show messages, upload a changed scene, ask for a
    /// redraw if something visible changed.
    fn sync(&mut self) {
        if let Some(message) = self.editor.take_message() {
            eprintln!("{message}");
        }
        if let Some(gfx) = self.gfx.as_mut() {
            if self.editor.take_scene_dirty() {
                gfx.renderer.set_scene(self.editor.scene());
            }
            if self.editor.take_redraw() {
                gfx.window.request_redraw();
            }
            gfx.window.set_title(&format!(
                "modeler viewport - {}{} - {}",
                if self.editor.is_dirty() { "* " } else { "" },
                self.file.display(),
                self.editor.status()
            ));
        }
    }

    /// A window cannot ask a question, so the first try only warns and a
    /// second identical try goes ahead. Returns true if it may proceed.
    fn confirm_discard(&mut self, doing: &str) -> bool {
        if !self.editor.is_dirty() || self.warned {
            self.warned = false;
            return true;
        }
        self.warned = true;
        eprintln!("There are unsaved changes (Ctrl+S saves). Repeat {doing} to discard them.");
        false
    }

    /// Ctrl+S: write the scene to the project file.
    fn save_project(&mut self) {
        match modeler_core::project::save_file(self.editor.scene(), &self.file) {
            Ok(()) => {
                self.editor.mark_saved();
                println!("saved {}", self.file.display());
            }
            Err(e) => eprintln!("could not save {}: {e}", self.file.display()),
        }
    }

    /// Ctrl+O (and the command line): replace the scene with the file's.
    /// Undo history and selection start fresh; a bad file changes nothing.
    fn open_project(&mut self, path: std::path::PathBuf) {
        if !self.confirm_discard("opening a file") {
            return;
        }
        match modeler_core::project::load_file(&path) {
            Ok(scene) => {
                println!("opened {}", path.display());
                self.editor.replace_scene(scene);
                self.file = path;
            }
            Err(e) => eprintln!("could not open {}: {e}", path.display()),
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_none() {
            self.init_graphics(event_loop);
            self.sync();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.confirm_discard("closing the window") {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(gfx) = self.gfx.as_mut() {
                    gfx.config.width = size.width.max(1);
                    gfx.config.height = size.height.max(1);
                    gfx.surface.configure(&gfx.device, &gfx.config);
                    self.editor.resize(gfx.config.width, gfx.config.height);
                }
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                return;
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    _ => return,
                };
                let (x, y) = self.cursor;
                match state {
                    ElementState::Pressed => self.editor.pointer_down(x, y, button),
                    ElementState::Released => self.editor.pointer_up(x, y, button, self.mods()),
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x, position.y);
                self.editor
                    .pointer_move(position.x, position.y, self.mods());
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                self.editor.wheel(lines);
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let mods = self.mods();
                // Only the keys that warn keep a pending warning alive.
                let guarded = match event.logical_key.as_ref() {
                    Key::Character(c) => mods.ctrl && c.eq_ignore_ascii_case("o"),
                    Key::Named(NamedKey::Escape) => true,
                    _ => false,
                };
                if !guarded {
                    self.warned = false;
                }
                match event.logical_key.as_ref() {
                    // Files belong to the window, not the editor.
                    Key::Character(c) if mods.ctrl && c.eq_ignore_ascii_case("s") => {
                        self.save_project()
                    }
                    Key::Character(c) if mods.ctrl && c.eq_ignore_ascii_case("o") => {
                        let path = self.file.clone();
                        self.open_project(path);
                    }
                    Key::Character(c) => {
                        self.editor.key(c, mods);
                    }
                    Key::Named(NamedKey::Escape) => {
                        // Escape abandons a drag in progress; otherwise it quits.
                        if !self.editor.key("Escape", mods) && self.confirm_discard("quitting") {
                            event_loop.exit();
                        }
                    }
                    _ => return,
                }
            }
            _ => return,
        }
        self.sync();
    }
}

fn main() {
    let mut app = App::new();
    // `viewer some.modeler --bevel-width 0.4 --bevel-segments 5`
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let name = arg.to_string_lossy().into_owned();
        let value = |args: &mut dyn Iterator<Item = std::ffi::OsString>| {
            args.next()
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let result = match name.as_str() {
            "--bevel-width" => value(&mut args)
                .parse::<f32>()
                .map_err(|_| "the bevel width must be a number".to_string())
                .and_then(|w| app.editor.set_bevel_width(w)),
            "--bevel-segments" => value(&mut args)
                .parse::<u32>()
                .map_err(|_| "bevel segments must be a whole number".to_string())
                .and_then(|n| app.editor.set_bevel_segments(n)),
            "--extrude-distance" => value(&mut args)
                .parse::<f32>()
                .map_err(|_| "the extrude distance must be a number".to_string())
                .and_then(|d| app.editor.set_extrude_distance(d)),
            "--loop-cuts" => value(&mut args)
                .parse::<u32>()
                .map_err(|_| "loop cuts must be a whole number".to_string())
                .and_then(|n| app.editor.set_loop_cuts(n)),
            _ => {
                app.open_project(arg.into());
                Ok(())
            }
        };
        if let Err(message) = result {
            eprintln!("{name}: {message}");
            std::process::exit(2);
        }
    }
    let event_loop = EventLoop::new().expect("could not start the event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    event_loop.run_app(&mut app).expect("event loop failed");
}
