//! Rendering without a window: create a GPU, draw a frame into a texture and
//! read the pixels back. Used to check the renderer's output as an image
//! (including on machines with no display) and later for thumbnails and
//! exported renders.
//!
//! Not available on the web, where reading pixels back is asynchronous and
//! belongs to the browser's event loop.

use crate::camera::OrbitCamera;
use crate::renderer::{Renderer, ViewportSettings};

/// The format offscreen images are drawn in: sRGB, so a saved PNG looks the
/// same as the window does.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// A GPU with no window attached.
pub struct HeadlessGpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Which adapter was picked, e.g. "NVIDIA GeForce RTX 4070 Ti SUPER" or
    /// "llvmpipe" (a software fallback with no real GPU).
    pub adapter_name: String,
}

impl HeadlessGpu {
    pub async fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("no graphics adapter available: {e}"))?;
        let adapter_name = adapter.get_info().name;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .map_err(|e| format!("could not open the graphics device: {e}"))?;
        Ok(Self {
            device,
            queue,
            adapter_name,
        })
    }

    pub fn renderer(&self) -> Renderer {
        Renderer::new(self.device.clone(), self.queue.clone(), OFFSCREEN_FORMAT)
    }
}

impl Renderer {
    /// Draw one frame and return it as tightly packed RGBA bytes
    /// (`width * height * 4`, top row first). The renderer must have been
    /// created with [`OFFSCREEN_FORMAT`], which [`HeadlessGpu::renderer`] does.
    pub fn render_to_rgba(
        &mut self,
        width: u32,
        height: u32,
        camera: &OrbitCamera,
        settings: &ViewportSettings,
    ) -> Vec<u8> {
        assert_eq!(
            self.target_format, OFFSCREEN_FORMAT,
            "render_to_rgba needs a renderer created with OFFSCREEN_FORMAT"
        );
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.render(
            &texture.create_view(&Default::default()),
            (width, height),
            camera,
            settings,
        );

        // The GPU insists each row of the copy starts at a multiple of 256
        // bytes, so rows are padded; the padding is stripped off below.
        let row_bytes = width * 4;
        let padded_row = row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (padded_row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback copy"),
            });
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

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("waiting for the GPU failed");
        rx.recv()
            .expect("map callback dropped")
            .expect("could not read the image back from the GPU");

        let padded = slice
            .get_mapped_range()
            .expect("could not view the mapped image");
        let mut pixels = Vec::with_capacity((row_bytes * height) as usize);
        for row in padded.chunks(padded_row as usize) {
            pixels.extend_from_slice(&row[..row_bytes as usize]);
        }
        drop(padded);
        readback.unmap();
        pixels
    }
}
