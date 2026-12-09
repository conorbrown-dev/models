//! The modeler viewport for the browser. JavaScript creates a `Viewport` on a
//! `<canvas>`, forwards mouse input to it, and calls `render` each frame.
//! Everything else (camera, scene upload, drawing) is the same Rust code the
//! desktop viewer runs.

#![cfg(target_arch = "wasm32")]

use modeler_core::Vec3;
use modeler_render::{demo::demo_scene, DisplayMode, OrbitCamera, Renderer, ViewportSettings};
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
    camera: OrbitCamera,
    settings: ViewportSettings,
    adapter_name: String,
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

        let mut renderer = Renderer::new(device.clone(), queue.clone(), render_format);
        renderer.set_scene(&demo_scene());
        let mut camera = OrbitCamera::default();
        camera.frame_bounds(Vec3::new(-4.6, 0.0, -1.0), Vec3::new(4.6, 1.8, 1.0));
        Ok(Viewport {
            _instance: instance,
            surface,
            config,
            render_format,
            device,
            queue,
            renderer,
            camera,
            settings: ViewportSettings::default(),
            adapter_name,
        })
    }

    pub fn adapter_name(&self) -> String {
        self.adapter_name.clone()
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.camera.orbit(dx, dy);
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        self.camera.pan(dx, dy);
    }

    pub fn zoom(&mut self, factor: f32) {
        self.camera.zoom(factor);
    }

    /// 0 = solid, 1 = wireframe, anything else = solid with wireframe.
    pub fn set_mode(&mut self, mode: u32) {
        self.settings.mode = match mode {
            0 => DisplayMode::Solid,
            1 => DisplayMode::Wireframe,
            _ => DisplayMode::SolidWithWireframe,
        };
    }

    /// Draw one frame offscreen and return it as RGBA bytes (top row first).
    /// Used for exporting images and for checking the output automatically,
    /// since headless browsers cannot screenshot a WebGPU canvas.
    pub async fn read_pixels(&mut self) -> Result<Vec<u8>, JsValue> {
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
        self.renderer.render(
            &texture.create_view(&Default::default()),
            (width, height),
            &self.camera,
            &self.settings,
        );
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

        // In the browser we cannot block waiting for the GPU, so wrap the
        // "mapping finished" callback in a JavaScript promise and await it.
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
        self.renderer.render(
            &view,
            (self.config.width, self.config.height),
            &self.camera,
            &self.settings,
        );
        self.queue.present(frame);
    }
}
