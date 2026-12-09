//! A native window showing the demo scene.
//!
//!   left-drag or middle-drag   orbit       right-drag, or shift + drag   pan
//!   scroll wheel               zoom        1 / 2 / 3   solid, wireframe, both
//!   click                      select      shift/ctrl + click   add / toggle
//!   Ctrl+Z / Ctrl+Shift+Z     undo / redo
//!   Ctrl+S / Ctrl+O           save / reopen the project file (viewer [file])
//!   O / V / E / F              pick objects / points / edges / faces
//!   B / N                      bevel selected edges / cycle bevel roundness (1, 2, 4, 8)
//!   H                          frame all   G           toggle grid
//!   M / R / C                  move / rotate / scale handles (press again to hide);
//!                              drag a handle, Ctrl snaps, Esc cancels
//!
//!     cargo run -p modeler-render --example viewer

use modeler_core::{Gizmo, GizmoKind, Handle, History, PickMode, SelectOp, TransformSession, Vec3};
use modeler_render::{
    demo::demo_scene, DisplayMode, OrbitCamera, OverlayLine, Renderer, ViewportSettings,
};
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

struct App {
    gfx: Option<Gfx>,
    camera: OrbitCamera,
    settings: ViewportSettings,
    scene: modeler_core::Scene,
    history: History,
    pick_mode: PickMode,
    /// Q: left-drag draws a selection box instead of orbiting.
    box_mode: bool,
    /// M, R or C: which handles are showing.
    tool: Option<GizmoKind>,
    /// The handle under the mouse, and the one being dragged.
    hover: Option<Handle>,
    session: Option<(TransformSession, Handle)>,
    /// T: box select also takes things hidden behind other things.
    xray: bool,
    /// N: how many strips a bevel is made of (1 is flat, more is rounded).
    bevel_segments: u32,
    dragging: Option<MouseButton>,
    /// Where the mouse button went down, to tell a click from a drag.
    press_at: (f64, f64),
    modifiers: ModifiersState,
    last_cursor: (f64, f64),
    /// The project file this scene was loaded from or last saved to.
    file: std::path::PathBuf,
}

impl App {
    fn new() -> Self {
        let mut camera = OrbitCamera::default();
        camera.frame_bounds(Vec3::new(-4.6, 0.0, -1.0), Vec3::new(4.6, 1.8, 1.0));
        Self {
            gfx: None,
            camera,
            settings: ViewportSettings::default(),
            scene: demo_scene(),
            history: History::new(),
            pick_mode: PickMode::Object,
            box_mode: false,
            tool: None,
            hover: None,
            session: None,
            xray: false,
            bevel_segments: 1,
            dragging: None,
            press_at: (0.0, 0.0),
            modifiers: ModifiersState::empty(),
            last_cursor: (0.0, 0.0),
            file: std::path::PathBuf::from("untitled.modeler"),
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
        renderer.set_scene(&self.scene);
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
        let active = self.session.as_ref().map(|(_, h)| *h).or(self.hover);
        self.settings.overlay_lines = match self.tool {
            Some(kind) => match modeler_core::transform_target(&self.scene, self.pick_mode) {
                Some((_, pivot)) => {
                    let size = self.camera.world_size_on_screen(pivot, 0.17);
                    Gizmo::new(pivot, size)
                        .lines(kind)
                        .into_iter()
                        .map(|l| {
                            let color = handle_color(l.handle, active == Some(l.handle));
                            OverlayLine {
                                a: [l.a.x, l.a.y, l.a.z],
                                b: [l.b.x, l.b.y, l.b.z],
                                color,
                                width_px: l.width_px,
                            }
                        })
                        .collect()
                }
                None => Vec::new(),
            },
            None => Vec::new(),
        };
        gfx.renderer.render(
            &view,
            (gfx.config.width, gfx.config.height),
            &self.camera,
            &self.settings,
        );
        gfx.window.pre_present_notify();
        gfx.queue.present(frame);
    }

    /// A click: pick what is under the cursor and select it.
    fn click(&mut self) {
        let Some(gfx) = self.gfx.as_ref() else { return };
        let (w, h) = (gfx.config.width as f32, gfx.config.height as f32);
        let Some(ray) =
            self.camera
                .pick_ray(self.last_cursor.0 as f32, self.last_cursor.1 as f32, w, h)
        else {
            return;
        };
        let op = if self.modifiers.control_key() || self.modifiers.super_key() {
            SelectOp::Toggle
        } else if self.modifiers.shift_key() {
            SelectOp::Add
        } else {
            SelectOp::Replace
        };
        let _ =
            modeler_core::select_at(&mut self.scene, &mut self.history, &ray, self.pick_mode, op);
        self.refresh_scene();
    }

    fn set_pick_mode(&mut self, mode: PickMode) {
        self.pick_mode = mode;
        self.update_title();
    }

    /// Ctrl+S: write the scene to the project file.
    fn save_project(&mut self) {
        match modeler_core::project::save_file(&self.scene, &self.file) {
            Ok(()) => println!("saved {}", self.file.display()),
            Err(e) => eprintln!("could not save {}: {e}", self.file.display()),
        }
        self.update_title();
    }

    /// Ctrl+O (and the command line): replace the scene with the file's.
    /// Undo history and selection start fresh; a bad file changes nothing.
    fn open_project(&mut self, path: std::path::PathBuf) {
        match modeler_core::project::load_file(&path) {
            Ok(scene) => {
                println!("opened {}", path.display());
                self.scene = scene;
                self.history = History::new();
                self.session = None;
                self.hover = None;
                self.file = path;
                self.refresh_scene();
            }
            Err(e) => eprintln!("could not open {}: {e}", path.display()),
        }
        self.update_title();
    }

    fn update_title(&self) {
        if let Some(gfx) = &self.gfx {
            gfx.window.set_title(&format!(
                "modeler viewport - {} - picking {:?} - bevel x{}{}{}",
                self.file.display(),
                self.pick_mode,
                self.bevel_segments,
                if self.box_mode { " - box select" } else { "" },
                if self.box_mode && self.xray {
                    " (x-ray)"
                } else {
                    ""
                },
            ));
        }
    }

    /// The handle under the mouse for the current tool, if any.
    fn handle_at_cursor(&self) -> Option<Handle> {
        let kind = self.tool?;
        let gfx = self.gfx.as_ref()?;
        let (_, pivot) = modeler_core::transform_target(&self.scene, self.pick_mode)?;
        let (w, h) = (gfx.config.width as f32, gfx.config.height as f32);
        let gizmo = Gizmo::new(pivot, self.camera.world_size_on_screen(pivot, 0.17));
        gizmo.hit(
            kind,
            &self.camera.view_projection(w / h),
            (w, h),
            (self.last_cursor.0 as f32, self.last_cursor.1 as f32),
            10.0,
        )
    }

    /// Start dragging the handle under the mouse, if there is one.
    fn begin_gizmo_drag(&mut self) -> bool {
        let (Some(kind), Some(handle)) = (self.tool, self.handle_at_cursor()) else {
            return false;
        };
        let (Some((target, pivot)), Some(ndc), Some(gfx)) = (
            modeler_core::transform_target(&self.scene, self.pick_mode),
            self.to_ndc(self.last_cursor),
            self.gfx.as_ref(),
        ) else {
            return false;
        };
        let (w, h) = (gfx.config.width as f32, gfx.config.height as f32);
        let Some(ray) =
            self.camera
                .pick_ray(self.last_cursor.0 as f32, self.last_cursor.1 as f32, w, h)
        else {
            return false;
        };
        let session = TransformSession::begin(
            &self.scene,
            &target,
            kind,
            handle,
            pivot,
            &self.camera.view_projection(w / h),
            &ray,
            ndc,
        );
        self.session = session.map(|s| (s, handle));
        self.session.is_some()
    }

    fn set_tool(&mut self, kind: GizmoKind) {
        self.tool = if self.tool == Some(kind) {
            None
        } else {
            Some(kind)
        };
        self.hover = None;
        self.redraw();
    }

    /// Screen position in pixels to the -1..1 coordinates picking uses.
    fn to_ndc(&self, (x, y): (f64, f64)) -> Option<(f32, f32)> {
        let gfx = self.gfx.as_ref()?;
        let (w, h) = (gfx.config.width as f64, gfx.config.height as f64);
        Some(((2.0 * x / w - 1.0) as f32, (1.0 - 2.0 * y / h) as f32))
    }

    /// Finish a box drag: select everything inside the rectangle.
    fn finish_box(&mut self) {
        self.settings.selection_rect = None;
        let (Some(a), Some(b), Some(gfx)) = (
            self.to_ndc(self.press_at),
            self.to_ndc(self.last_cursor),
            self.gfx.as_ref(),
        ) else {
            return;
        };
        let aspect = gfx.config.width as f32 / gfx.config.height as f32;
        let op = if self.modifiers.control_key() || self.modifiers.super_key() {
            SelectOp::Remove
        } else if self.modifiers.shift_key() {
            SelectOp::Add
        } else {
            SelectOp::Replace
        };
        let visibility = if self.xray {
            modeler_core::Visibility::XRay
        } else {
            modeler_core::Visibility::VisibleOnly
        };
        let _ = modeler_core::box_select(
            &mut self.scene,
            &mut self.history,
            &self.camera.view_projection(aspect),
            modeler_core::ScreenRect::from_corners(a.0, a.1, b.0, b.1),
            self.pick_mode,
            op,
            visibility,
        );
        self.refresh_scene();
    }

    fn refresh_scene(&mut self) {
        if let Some(gfx) = self.gfx.as_mut() {
            gfx.renderer.set_scene(&self.scene);
        }
        self.redraw();
    }

    fn redraw(&self) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_none() {
            self.init_graphics(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gfx) = self.gfx.as_mut() {
                    gfx.config.width = size.width.max(1);
                    gfx.config.height = size.height.max(1);
                    gfx.surface.configure(&gfx.device, &gfx.config);
                }
                self.redraw();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::MouseInput { state, button, .. } => {
                match state {
                    ElementState::Pressed => {
                        self.dragging = Some(button);
                        self.press_at = self.last_cursor;
                        if button == MouseButton::Left && self.begin_gizmo_drag() {
                            self.redraw();
                        }
                    }
                    ElementState::Released => {
                        self.dragging = None;
                        if let Some((session, _)) = self.session.take() {
                            let _ = session.finish(&mut self.scene, &mut self.history);
                            self.refresh_scene();
                            return;
                        }
                        // Hardly any movement since the press: a click, not a drag.
                        let moved = (self.last_cursor.0 - self.press_at.0)
                            .hypot(self.last_cursor.1 - self.press_at.1);
                        if button == MouseButton::Left && moved < 4.0 {
                            self.settings.selection_rect = None;
                            self.click();
                        } else if button == MouseButton::Left && self.box_mode {
                            self.finish_box();
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (dx, dy) = (
                    position.x - self.last_cursor.0,
                    position.y - self.last_cursor.1,
                );
                self.last_cursor = (position.x, position.y);
                if let Some((session, _)) = &self.session {
                    if let (Some(gfx), Some(ndc)) =
                        (self.gfx.as_ref(), self.to_ndc(self.last_cursor))
                    {
                        let (w, h) = (gfx.config.width as f32, gfx.config.height as f32);
                        if let Some(ray) = self.camera.pick_ray(
                            self.last_cursor.0 as f32,
                            self.last_cursor.1 as f32,
                            w,
                            h,
                        ) {
                            session.update(
                                &mut self.scene,
                                &ray,
                                ndc,
                                self.modifiers.control_key(),
                            );
                            self.refresh_scene();
                        }
                    }
                    return;
                }
                let Some(button) = self.dragging else {
                    // Not dragging: light up the handle under the mouse.
                    let hover = self.handle_at_cursor();
                    if hover != self.hover {
                        self.hover = hover;
                        self.redraw();
                    }
                    return;
                };
                if button == MouseButton::Left && self.box_mode {
                    if let (Some(a), Some(b)) =
                        (self.to_ndc(self.press_at), self.to_ndc(self.last_cursor))
                    {
                        self.settings.selection_rect =
                            Some([a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]);
                        self.redraw();
                    }
                    return;
                }
                let height = self.gfx.as_ref().map_or(800.0, |g| g.config.height as f64);
                let panning = button == MouseButton::Right || self.modifiers.shift_key();
                if panning {
                    // Dragging across the whole height moves the view by its
                    // whole visible height: the scene follows the cursor.
                    self.camera.pan((dx / height) as f32, (dy / height) as f32);
                } else {
                    // Dragging across the window height swings half a turn.
                    let per_pixel = std::f32::consts::PI / height as f32;
                    self.camera
                        .orbit(dx as f32 * per_pixel, dy as f32 * per_pixel);
                }
                self.redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                self.camera.zoom(0.9f32.powf(lines));
                self.redraw();
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.logical_key.as_ref() {
                    Key::Character("1") => self.settings.mode = DisplayMode::Solid,
                    Key::Character("2") => self.settings.mode = DisplayMode::Wireframe,
                    Key::Character("3") => self.settings.mode = DisplayMode::SolidWithWireframe,
                    Key::Character("o") | Key::Character("O")
                        if self.modifiers.control_key() || self.modifiers.super_key() =>
                    {
                        let path = self.file.clone();
                        self.open_project(path);
                    }
                    Key::Character("o") | Key::Character("O") => {
                        self.set_pick_mode(PickMode::Object)
                    }
                    Key::Character("v") | Key::Character("V") => {
                        self.set_pick_mode(PickMode::Vertex)
                    }
                    Key::Character("e") | Key::Character("E") => self.set_pick_mode(PickMode::Edge),
                    Key::Character("f") | Key::Character("F") => self.set_pick_mode(PickMode::Face),
                    Key::Character("g") | Key::Character("G") => {
                        self.settings.show_grid = !self.settings.show_grid
                    }
                    Key::Character("h") | Key::Character("H") => {
                        self.camera
                            .frame_bounds(Vec3::new(-4.6, 0.0, -1.0), Vec3::new(4.6, 1.8, 1.0));
                    }
                    Key::Character("z") | Key::Character("Z")
                        if self.modifiers.control_key() || self.modifiers.super_key() =>
                    {
                        let _ = if self.modifiers.shift_key() {
                            self.history.redo(&mut self.scene)
                        } else {
                            self.history.undo(&mut self.scene)
                        };
                        self.refresh_scene();
                    }
                    Key::Character("x") | Key::Character("X") => {
                        // Extrude the selected faces out (Shift: inward).
                        let distance = if self.modifiers.shift_key() {
                            -0.5
                        } else {
                            0.5
                        };
                        let Some(node) = self.scene.selection().active() else {
                            return;
                        };
                        match modeler_core::extrude_selected_faces(
                            &mut self.scene,
                            &mut self.history,
                            node,
                            distance,
                        ) {
                            Ok(_) => self.refresh_scene(),
                            Err(e) => {
                                eprintln!("extrude: {e}");
                                return;
                            }
                        }
                    }
                    Key::Character("l") | Key::Character("L") => {
                        // Loop cut along the selected edge (Shift: two cuts).
                        let cuts = if self.modifiers.shift_key() { 2 } else { 1 };
                        let Some(node) = self.scene.selection().active() else {
                            return;
                        };
                        match modeler_core::loop_cut_selected_edge(
                            &mut self.scene,
                            &mut self.history,
                            node,
                            cuts,
                        ) {
                            Ok(_) => self.refresh_scene(),
                            Err(e) => {
                                eprintln!("loop cut: {e}");
                                return;
                            }
                        }
                    }
                    Key::Character("s") | Key::Character("S")
                        if self.modifiers.control_key() || self.modifiers.super_key() =>
                    {
                        self.save_project();
                    }
                    Key::Character("s") | Key::Character("S") => {
                        // Smooth the active object (Catmull-Clark subdivision).
                        let Some(node) = self.scene.selection().active() else {
                            return;
                        };
                        match modeler_core::subdivide_node(
                            &mut self.scene,
                            &mut self.history,
                            node,
                            1,
                        ) {
                            Ok(()) => self.refresh_scene(),
                            Err(e) => {
                                eprintln!("subdivide: {e}");
                                return;
                            }
                        }
                    }
                    Key::Character("b") | Key::Character("B") => {
                        // Bevel the selected edges (Shift: wider).
                        let width = if self.modifiers.shift_key() {
                            0.3
                        } else {
                            0.15
                        };
                        let Some(node) = self.scene.selection().active() else {
                            return;
                        };
                        match modeler_core::bevel_selected_edges(
                            &mut self.scene,
                            &mut self.history,
                            node,
                            width,
                            self.bevel_segments,
                        ) {
                            Ok(_) => self.refresh_scene(),
                            Err(e) => {
                                eprintln!("bevel: {e}");
                                return;
                            }
                        }
                    }
                    Key::Character("n") | Key::Character("N") => {
                        // Cycle how round the next bevel is: 1, 2, 4, 8 strips.
                        self.bevel_segments = match self.bevel_segments {
                            1 => 2,
                            2 => 4,
                            4 => 8,
                            _ => 1,
                        };
                        self.update_title();
                    }
                    Key::Character("q") | Key::Character("Q") => {
                        self.box_mode = !self.box_mode;
                        self.update_title();
                    }
                    Key::Character("t") | Key::Character("T") => {
                        self.xray = !self.xray;
                        self.update_title();
                    }
                    Key::Character("m") | Key::Character("M") => self.set_tool(GizmoKind::Move),
                    Key::Character("r") | Key::Character("R") => self.set_tool(GizmoKind::Rotate),
                    Key::Character("c") | Key::Character("C") => self.set_tool(GizmoKind::Scale),
                    Key::Named(NamedKey::Escape) => {
                        // Escape abandons a drag in progress; otherwise it quits.
                        if let Some((session, _)) = self.session.take() {
                            session.cancel(&mut self.scene);
                            self.refresh_scene();
                        } else {
                            event_loop.exit();
                        }
                    }
                    _ => return,
                }
                self.redraw();
            }
            _ => {}
        }
    }
}

fn main() {
    let mut app = App::new();
    // `viewer some.modeler` opens that file at startup.
    if let Some(path) = std::env::args_os().nth(1) {
        app.open_project(path.into());
    }
    let event_loop = EventLoop::new().expect("could not start the event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    event_loop.run_app(&mut app).expect("event loop failed");
}

/// Red, green and blue for x, y and z; white for the middle handle; yellow
/// for the one being used.
fn handle_color(handle: Handle, lit: bool) -> [f32; 4] {
    use modeler_core::Axis;
    if lit {
        return [1.0, 0.9, 0.25, 1.0];
    }
    match handle {
        Handle::Axis(Axis::X) => [0.93, 0.27, 0.27, 1.0],
        Handle::Axis(Axis::Y) => [0.5, 0.85, 0.3, 1.0],
        Handle::Axis(Axis::Z) => [0.3, 0.55, 1.0, 1.0],
        Handle::Uniform => [0.9, 0.9, 0.9, 1.0],
    }
}
