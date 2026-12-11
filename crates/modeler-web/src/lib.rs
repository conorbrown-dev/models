//! The modeler viewport for the browser. JavaScript creates a `Viewport` on a
//! `<canvas>`, forwards mouse input to it, and calls `render` each frame.
//! Everything else (camera, scene upload, drawing) is the same Rust code the
//! desktop viewer runs.

#![cfg(target_arch = "wasm32")]

use modeler_core::{NodeId, SelectOp};
use modeler_render::{demo::demo_scene, Action, Button, Editor, Modifiers, Renderer};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

#[wasm_bindgen]
pub struct Viewport {
    /// Must outlive the device and surface made from it.
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// What we actually draw in: an sRGB view of the canvas's plain 8-bit
    /// format, because browsers offer no sRGB canvas format of their own.
    render_format: wgpu::TextureFormat,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    editor: Editor,
    adapter_name: String,
    /// Neighbouring files handed over for the next model import.
    import_files: Vec<(String, Vec<u8>)>,
}

fn err(msg: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&msg.to_string())
}

#[wasm_bindgen]
impl Viewport {
    /// Fails with a readable message if the browser has no WebGPU.
    pub async fn create(canvas: HtmlCanvasElement) -> Result<Viewport, JsValue> {
        console_error_panic_hook::set_once();
        let (width, height) = (canvas.width().max(1), canvas.height().max(1));
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(err)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(|e| err(format!("no WebGPU adapter: {e}")))?;
        let adapter_name = adapter.get_info().name;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .map_err(err)?;
        // Show GPU validation errors in the browser console instead of
        // letting them vanish; they are the only clue when a frame is wrong.
        device.on_uncaptured_error(std::sync::Arc::new(|e: wgpu::Error| {
            web_sys::console::error_1(&JsValue::from_str(&format!("GPU error: {e}")));
        }));
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or_else(|| err("surface not supported"))?;
        // Pick a plain 8-bit format (the default can be a 16-bit HDR one) and
        // draw into an sRGB view of it so colours match the desktop viewer.
        let caps = surface.get_capabilities(&adapter);
        let base = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            })
            .ok_or_else(|| err("canvas offers no 8-bit format"))?;
        let render_format = base.add_srgb_suffix();
        config.format = base;
        config.view_formats = vec![render_format];
        surface.configure(&device, &config);

        let renderer = Renderer::new(device.clone(), queue.clone(), render_format);
        let mut editor = Editor::new(demo_scene());
        editor.resize(config.width, config.height);
        Ok(Viewport {
            _instance: instance,
            surface,
            config,
            render_format,
            device,
            queue,
            renderer,
            editor,
            adapter_name,
            import_files: Vec::new(),
        })
    }

    pub fn adapter_name(&self) -> String {
        self.adapter_name.clone()
    }

    /// Call whenever the canvas changes size (in physical pixels).
    pub fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
        self.editor.resize(self.config.width, self.config.height);
    }

    // ---- input. Positions are in canvas pixels (physical), top left origin.

    pub fn pointer_move(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) {
        self.editor.pointer_move(x, y, Modifiers { shift, ctrl });
    }

    /// `button`: 0 left, 1 middle, 2 right (the same numbers as the web's
    /// `PointerEvent.button`).
    pub fn pointer_down(&mut self, x: f64, y: f64, button: u32) {
        if let Some(b) = button_from(button) {
            self.editor.pointer_down(x, y, b);
        }
    }

    pub fn pointer_up(&mut self, x: f64, y: f64, button: u32, shift: bool, ctrl: bool) {
        if let Some(b) = button_from(button) {
            self.editor.pointer_up(x, y, b, Modifiers { shift, ctrl });
        }
    }

    /// Positive zooms in. A browser wheel event's `deltaY / -100` is about
    /// one step.
    pub fn wheel(&mut self, lines: f32) {
        self.editor.wheel(lines);
    }

    /// A key (`event.key`). Returns false if it meant nothing here, so the
    /// page can leave it to the browser. `ctrl` should also be true for the
    /// Command key on a Mac.
    pub fn key(&mut self, key: &str, shift: bool, ctrl: bool) -> bool {
        self.editor.key(key, Modifiers { shift, ctrl })
    }

    /// Run an action by name, for buttons and menus: "undo", "redo",
    /// "extrude", "loop_cut", "subdivide", "bevel", "tool_move", "tool_extrude",
    /// "tool_bevel", "pick_face", "add_cube", "add_sphere", "add_cylinder",
    /// "add_plane", "add_again",
    /// "solid", "wire", "both" and so on (see `Action::from_name`). Returns
    /// false for an unknown name.
    pub fn action(&mut self, name: &str) -> bool {
        match Action::from_name(name) {
            Some(a) => {
                self.editor.do_action(a);
                true
            }
            None => false,
        }
    }

    /// Type an exact extrude distance (always positive; Shift+X goes inward).
    pub fn set_extrude_distance(&mut self, distance: f64) -> Result<(), JsValue> {
        self.editor
            .set_extrude_distance(distance as f32)
            .map_err(|e| JsValue::from_str(&e))
    }

    /// Type an exact number of loop cuts. Throws a message when it is not a
    /// whole number in range.
    pub fn set_loop_cuts(&mut self, cuts: f64) -> Result<(), JsValue> {
        let range = format!(
            "loop cuts must be a whole number from 1 to {}",
            modeler_render::editor::MAX_TYPED_CUTS
        );
        if cuts.fract() != 0.0 || !(0.0..=1e6).contains(&cuts) {
            return Err(JsValue::from_str(&range));
        }
        self.editor
            .set_loop_cuts(cuts as u32)
            .map_err(|e| JsValue::from_str(&e))
    }

    /// Type an exact bevel width. Throws a plain-words message when it is not
    /// a positive number.
    pub fn set_bevel_width(&mut self, width: f64) -> Result<(), JsValue> {
        self.editor
            .set_bevel_width(width as f32)
            .map_err(|e| JsValue::from_str(&e))
    }

    /// Type an exact number of bevel segments (1 is flat). Throws a message
    /// when it is not a whole number in range.
    pub fn set_bevel_segments(&mut self, segments: f64) -> Result<(), JsValue> {
        if segments.fract() != 0.0 || !(0.0..=1e6).contains(&segments) {
            return Err(JsValue::from_str(&format!(
                "bevel segments must be a whole number from 1 to {}",
                modeler_core::MAX_SEGMENTS
            )));
        }
        self.editor
            .set_bevel_segments(segments as u32)
            .map_err(|e| JsValue::from_str(&e))
    }

    // ---- what the page shows

    /// For a status line: the picking, bevel and selection modes.
    pub fn status(&self) -> String {
        self.editor.status()
    }

    /// The last error from a tool, once ("extrude: nothing is selected"),
    /// or undefined.
    pub fn take_message(&mut self) -> Option<String> {
        self.editor.take_message()
    }

    /// The modes, for highlighting buttons: `{pick: "object"|"vertex"|"edge"|
    /// "face", tool: "move"|"rotate"|"scale"|"extrude"|"bevel"|null, display: "solid"|"wire"|
    /// "both", box: bool, xray: bool, grid: bool, bevel_segments: n, bevel_width: w, extrude_distance: d, loop_cuts: n,
    /// orientation: "world"|"local"|"view", can_undo: bool, can_redo: bool}`.
    pub fn state(&self) -> js_sys::Object {
        use modeler_core::{GizmoKind, MeshTool, PickMode};
        use modeler_render::DisplayMode;
        let o = js_sys::Object::new();
        let set = |k: &str, v: JsValue| {
            let _ = js_sys::Reflect::set(&o, &JsValue::from_str(k), &v);
        };
        let e = &self.editor;
        set(
            "pick",
            JsValue::from_str(match e.pick_mode() {
                PickMode::Object => "object",
                PickMode::Vertex => "vertex",
                PickMode::Edge => "edge",
                PickMode::Face => "face",
            }),
        );
        set(
            "tool",
            match (e.tool(), e.mesh_tool()) {
                (Some(GizmoKind::Move), _) => JsValue::from_str("move"),
                (Some(GizmoKind::Rotate), _) => JsValue::from_str("rotate"),
                (Some(GizmoKind::Scale), _) => JsValue::from_str("scale"),
                (None, Some(MeshTool::Extrude)) => JsValue::from_str("extrude"),
                (None, Some(MeshTool::Bevel)) => JsValue::from_str("bevel"),
                (None, None) => JsValue::NULL,
            },
        );
        set(
            "display",
            JsValue::from_str(match e.display_mode() {
                DisplayMode::Solid => "solid",
                DisplayMode::Wireframe => "wire",
                DisplayMode::SolidWithWireframe => "both",
            }),
        );
        set("box", JsValue::from_bool(e.box_mode()));
        set("xray", JsValue::from_bool(e.xray()));
        set("grid", JsValue::from_bool(e.show_grid()));
        set("orientation", JsValue::from_str(e.orientation().name()));
        let distance = e
            .extrude_distance()
            .to_string()
            .parse::<f64>()
            .unwrap_or(0.0);
        set("extrude_distance", JsValue::from_f64(distance));
        set("loop_cuts", JsValue::from_f64(e.loop_cuts() as f64));
        // Through text, so 0.4 stays 0.4 and does not become 0.4000000059604645.
        let width = e.bevel_width().to_string().parse::<f64>().unwrap_or(0.0);
        set("bevel_width", JsValue::from_f64(width));
        set(
            "bevel_segments",
            JsValue::from_f64(e.bevel_segments() as f64),
        );
        set("can_undo", JsValue::from_bool(e.can_undo()));
        set("can_redo", JsValue::from_bool(e.can_redo()));
        o
    }

    /// Is there work that has not been saved? Selecting does not count.
    pub fn is_dirty(&self) -> bool {
        self.editor.is_dirty()
    }

    /// Call after the project was written out successfully.
    pub fn mark_saved(&mut self) {
        self.editor.mark_saved();
    }

    /// Call for work that did not come from a saved file (a restored
    /// autosave), so it still counts as unsaved.
    pub fn mark_modified(&mut self) {
        self.editor.mark_modified();
    }

    pub fn can_undo(&self) -> bool {
        self.editor.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.editor.can_redo()
    }

    /// The outliner rows in tree order: `[{id, name, depth, selected,
    /// active}, ...]`.
    pub fn outline(&self) -> js_sys::Array {
        self.editor
            .outline()
            .into_iter()
            .map(|row| {
                let o = js_sys::Object::new();
                let set = |k: &str, v: JsValue| {
                    let _ = js_sys::Reflect::set(&o, &JsValue::from_str(k), &v);
                };
                set("id", JsValue::from_f64(row.id.0 as f64));
                set("name", JsValue::from_str(&row.name));
                set("depth", JsValue::from_f64(row.depth as f64));
                set("selected", JsValue::from_bool(row.selected));
                set("active", JsValue::from_bool(row.active));
                JsValue::from(o)
            })
            .collect()
    }

    /// Select an object from the outliner. `mode`: "replace", "add" or
    /// "toggle".
    pub fn select_object(&mut self, id: u32, mode: &str) {
        let op = match mode {
            "add" => SelectOp::Add,
            "toggle" => SelectOp::Toggle,
            _ => SelectOp::Replace,
        };
        self.editor.select_object(NodeId(id), op);
    }

    // ---- the project, as text. The page decides where it goes (a download,
    // a file, browser storage); this only converts.

    pub fn project_text(&self) -> Result<String, JsValue> {
        self.editor.project_text().map_err(err)
    }

    /// Replace the scene. A bad project is refused with a readable message
    /// and changes nothing.
    pub fn load_project_text(&mut self, text: &str) -> Result<(), JsValue> {
        self.editor.load_project_text(text).map_err(err)
    }

    /// Hand over a file that the next model import may need (a `.bin` next
    /// to a `.gltf`). Cleared by `import_model`.
    pub fn import_resource(&mut self, name: &str, bytes: &[u8]) {
        self.import_files.push((name.to_string(), bytes.to_vec()));
    }

    /// Add a `.glb`, `.gltf` or `.obj` model to the scene (one undo step).
    /// Returns a sentence saying what was added or left out; an unusable file
    /// is refused with a readable message and changes nothing.
    pub fn import_model(&mut self, name: &str, bytes: &[u8]) -> Result<String, JsValue> {
        let files = std::mem::take(&mut self.import_files);
        self.editor.import_model(name, bytes, &files).map_err(err)
    }

    /// Draw one frame offscreen and start copying it back. Await the result's
    /// `pixels()` for RGBA bytes (top row first). Used for exporting images
    /// and for checking the output automatically, since headless browsers
    /// cannot screenshot a WebGPU canvas.
    ///
    /// Split in two so the viewport is not borrowed while the GPU finishes:
    /// the page keeps sending input and redrawing in the meantime.
    pub fn begin_snapshot(&mut self) -> Snapshot {
        let (width, height) = (self.config.width, self.config.height);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.render_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.draw_into(&texture.create_view(&Default::default()), (width, height));
        let row_bytes = width * 4;
        let padded_row = row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot readback"),
            size: (padded_row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        Snapshot {
            _texture: texture,
            readback,
            width,
            height,
            padded_row,
            render_format: self.render_format,
        }
    }

    pub fn render(&mut self) {
        use wgpu::CurrentSurfaceTexture as T;
        let frame = match self.surface.get_current_texture() {
            T::Success(f) => f,
            T::Suboptimal(f) => {
                self.surface.configure(&self.device, &self.config);
                f
            }
            T::Outdated | T::Lost => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.render_format),
            ..Default::default()
        });
        self.draw_into(&view, (self.config.width, self.config.height));
        self.queue.present(frame);
    }
}

impl Viewport {
    /// Draw the editor's scene, uploading it first if it changed.
    fn draw_into(&mut self, view: &wgpu::TextureView, size: (u32, u32)) {
        if self.editor.take_scene_dirty() {
            self.renderer.set_scene(self.editor.scene());
        }
        let camera = self.editor.camera().clone();
        self.renderer
            .render(view, size, &camera, self.editor.frame_settings());
    }
}

fn button_from(button: u32) -> Option<Button> {
    match button {
        0 => Some(Button::Left),
        1 => Some(Button::Middle),
        2 => Some(Button::Right),
        _ => None,
    }
}

/// A frame being copied back from the GPU. See `Viewport::begin_snapshot`.
#[wasm_bindgen]
pub struct Snapshot {
    /// Dropping a texture destroys it, which would cancel the copy still
    /// waiting on the GPU, so it is kept until the pixels have been read.
    _texture: wgpu::Texture,
    readback: wgpu::Buffer,
    width: u32,
    height: u32,
    padded_row: u32,
    render_format: wgpu::TextureFormat,
}

#[wasm_bindgen]
impl Snapshot {
    /// RGBA bytes, top row first, once the GPU has finished.
    pub async fn pixels(&self) -> Result<Vec<u8>, JsValue> {
        let row_bytes = self.width * 4;
        let (height, padded_row) = (self.height, self.padded_row);
        let readback = &self.readback;
        let slice = readback.slice(..);
        let promise = js_sys::Promise::new(&mut |resolve, reject| {
            slice.map_async(wgpu::MapMode::Read, move |result| match result {
                Ok(()) => {
                    let _ = resolve.call0(&JsValue::NULL);
                }
                Err(e) => {
                    let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&e.to_string()));
                }
            });
        });
        wasm_bindgen_futures::JsFuture::from(promise).await?;

        let padded = slice.get_mapped_range().map_err(err)?;
        let swap_red_blue = matches!(
            self.render_format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut pixels = Vec::with_capacity((row_bytes * height) as usize);
        for row in padded.chunks(padded_row as usize) {
            pixels.extend_from_slice(&row[..row_bytes as usize]);
        }
        drop(padded);
        readback.unmap();
        if swap_red_blue {
            for px in pixels.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        Ok(pixels)
    }
}
