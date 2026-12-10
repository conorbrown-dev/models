//! The viewport renderer. Hand it a scene, a camera and a texture to draw
//! into; it draws meshes (shaded, as wireframe, or both) and a ground grid.

use crate::camera::OrbitCamera;
use bytemuck::{Pod, Zeroable};
use modeler_core::{Mat4, Mesh, Scene, Vec3};
use std::collections::BTreeSet;

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// How meshes are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMode {
    /// Lit, filled surfaces.
    Solid,
    /// Edges only; you can see through the objects.
    Wireframe,
    /// Lit surfaces with their edges drawn on top, as in edit mode.
    SolidWithWireframe,
}

/// A line drawn on top of the scene (ignoring depth), used for the move,
/// rotate and scale handles.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct OverlayLine {
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// Straight (non-premultiplied) RGBA.
    pub color: [f32; 4],
    /// Thickness in screen pixels.
    pub width_px: f32,
}

#[derive(Clone, Debug)]
pub struct ViewportSettings {
    pub mode: DisplayMode,
    pub show_grid: bool,
    /// Background colour, linear RGB.
    pub background: [f64; 3],
    /// A rectangle to draw on top of everything (the box being dragged
    /// for box select), as `[min_x, min_y, max_x, max_y]` in screen
    /// coordinates where -1, -1 is the bottom left and 1, 1 the top right.
    pub selection_rect: Option<[f32; 4]>,
    /// Lines to draw over the scene, drawn before the selection rectangle.
    pub overlay_lines: Vec<OverlayLine>,
}

impl Default for ViewportSettings {
    fn default() -> Self {
        Self {
            mode: DisplayMode::SolidWithWireframe,
            show_grid: true,
            background: [0.045, 0.047, 0.055],
            selection_rect: None,
            overlay_lines: Vec::new(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [f32; 16],
    eye: [f32; 4],
    light_dir: [f32; 4],
    wire_color: [f32; 4],
    grid: [f32; 4],
    viewport: [f32; 4],
    rect: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ObjectUniform {
    model: [f32; 16],
    normal_matrix: [f32; 16],
    color: [f32; 4],
}

/// One mesh living on the GPU.
struct GpuObject {
    solid: wgpu::Buffer,
    solid_vertices: u32,
    wire: wgpu::Buffer,
    wire_vertices: u32,
    /// Selected parts of this mesh, if any: triangles for faces, and one
    /// instance per edge or point (drawn as screen-space quads).
    selected_faces: Option<(wgpu::Buffer, u32)>,
    selected_edges: Option<(wgpu::Buffer, u32)>,
    selected_points: Option<(wgpu::Buffer, u32)>,
    bind_group: wgpu::BindGroup,
}

struct DepthTarget {
    view: wgpu::TextureView,
    size: (u32, u32),
}

pub struct Renderer {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,
    object_layout: wgpu::BindGroupLayout,
    solid_pipeline: wgpu::RenderPipeline,
    wire_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    rect_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    highlight_face_pipeline: wgpu::RenderPipeline,
    highlight_edge_pipeline: wgpu::RenderPipeline,
    highlight_point_pipeline: wgpu::RenderPipeline,
    objects: Vec<GpuObject>,
    depth: Option<DepthTarget>,
    // Only the offscreen module reads this, and it is not built for the web.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) target_format: wgpu::TextureFormat,
}

impl Renderer {
    /// `target_format` must match the textures you will render into. Pass the
    /// window surface's format, or an sRGB format such as `Rgba8UnormSrgb`
    /// for offscreen images so colours match what a window would show.
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let uniform_entry = |visibility| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera layout"),
            entries: &[uniform_entry(
                wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            )],
        });
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("object layout"),
            entries: &[uniform_entry(
                wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            )],
        });

        let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("camera uniform"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera bind group"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&object_layout)],
            immediate_size: 0,
        });

        // The grid only needs the camera, not any object.
        let grid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });

        let solid_buffers = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
        }];
        let wire_buffers = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<[f32; 3]>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        }];

        let make_pipeline = |label: &str,
                             layout: &wgpu::PipelineLayout,
                             vs: &str,
                             fs: &str,
                             buffers: &[wgpu::VertexBufferLayout],
                             topology: wgpu::PrimitiveTopology,
                             depth_write: bool,
                             bias: wgpu::DepthBiasState,
                             blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &buffers.iter().cloned().map(Some).collect::<Vec<_>>(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
                    // Both sides of a surface are drawn; the shader tints the
                    // inside so inside-out meshes are obvious.
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias,
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        // Surfaces are pushed slightly back in depth so that wireframe lines
        // drawn exactly on them win the depth test instead of flickering.
        let push_back = wgpu::DepthBiasState {
            constant: 2,
            slope_scale: 1.0,
            clamp: 0.0,
        };
        let solid_pipeline = make_pipeline(
            "solid",
            &layout,
            "vs_solid",
            "fs_solid",
            &solid_buffers,
            wgpu::PrimitiveTopology::TriangleList,
            true,
            push_back,
            None,
        );
        let wire_pipeline = make_pipeline(
            "wire",
            &layout,
            "vs_wire",
            "fs_wire",
            &wire_buffers,
            wgpu::PrimitiveTopology::LineList,
            true,
            wgpu::DepthBiasState::default(),
            None,
        );
        let grid_pipeline = make_pipeline(
            "grid",
            &grid_layout,
            "vs_grid",
            "fs_grid",
            &[],
            wgpu::PrimitiveTopology::TriangleList,
            false,
            wgpu::DepthBiasState::default(),
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );

        let overlay_instances = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<OverlayLine>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32
            ],
        }];
        let overlay_pipeline = make_pipeline(
            "overlay lines",
            &grid_layout,
            "vs_overlay",
            "fs_overlay",
            &overlay_instances,
            wgpu::PrimitiveTopology::TriangleList,
            false,
            wgpu::DepthBiasState::default(),
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        let rect_pipeline = make_pipeline(
            "selection rectangle",
            &grid_layout,
            "vs_rect",
            "fs_rect",
            &[],
            wgpu::PrimitiveTopology::TriangleList,
            false,
            wgpu::DepthBiasState::default(),
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );

        let edge_instances = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<[f32; 6]>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
        }];
        let point_instances = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<[f32; 3]>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        }];
        let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
        let no_bias = wgpu::DepthBiasState::default();
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let highlight_face_pipeline = make_pipeline(
            "highlight faces",
            &layout,
            "vs_solid",
            "fs_hl_face",
            &solid_buffers,
            tri,
            false,
            no_bias,
            blend,
        );
        let highlight_edge_pipeline = make_pipeline(
            "highlight edges",
            &layout,
            "vs_hl_edge",
            "fs_hl_edge",
            &edge_instances,
            tri,
            false,
            no_bias,
            blend,
        );
        let highlight_point_pipeline = make_pipeline(
            "highlight points",
            &layout,
            "vs_hl_point",
            "fs_hl_point",
            &point_instances,
            tri,
            false,
            no_bias,
            blend,
        );

        Self {
            device,
            queue,
            camera_buffer,
            camera_bind_group,
            object_layout,
            solid_pipeline,
            wire_pipeline,
            grid_pipeline,
            rect_pipeline,
            overlay_pipeline,
            highlight_face_pipeline,
            highlight_edge_pipeline,
            highlight_point_pipeline,
            objects: Vec::new(),
            depth: None,
            target_format,
        }
    }

    /// Rebuild the GPU copy of every mesh in the scene. Call this after the
    /// scene changes. (Later this will update only what changed.)
    pub fn set_scene(&mut self, scene: &Scene) {
        self.objects.clear();
        for node in scene.nodes() {
            let Some(mesh) = &node.mesh else { continue };
            let Ok(model) = scene.world_matrix(node.id) else {
                continue;
            };
            let solid = solid_vertices(mesh);
            let wire = wire_vertices(mesh);
            if solid.is_empty() {
                continue;
            }
            // Directions need the inverse-transpose of the model matrix,
            // otherwise an unevenly stretched object is lit wrongly.
            let normal_matrix = model.inverse().map(|inv| transpose(&inv)).unwrap_or(model);
            let uniform = ObjectUniform {
                model: model.m,
                normal_matrix: normal_matrix.m,
                color: shade_for_selection(palette(node.id.0), scene, node.id),
            };
            let uniform_buffer = upload_buffer(
                &self.device,
                &self.queue,
                Some("object uniform"),
                bytemuck::bytes_of(&uniform),
                wgpu::BufferUsages::UNIFORM,
            );
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("object bind group"),
                layout: &self.object_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                }],
            });
            let solid_buffer = upload_buffer(
                &self.device,
                &self.queue,
                Some("solid vertices"),
                bytemuck::cast_slice(&solid),
                wgpu::BufferUsages::VERTEX,
            );
            let wire_buffer = upload_buffer(
                &self.device,
                &self.queue,
                Some("wire vertices"),
                bytemuck::cast_slice(&wire),
                wgpu::BufferUsages::VERTEX,
            );
            let (selected_faces, selected_edges, selected_points) =
                self.selected_parts(scene, node.id, mesh);
            self.objects.push(GpuObject {
                solid: solid_buffer,
                solid_vertices: solid.len() as u32,
                wire: wire_buffer,
                wire_vertices: wire.len() as u32,
                selected_faces,
                selected_edges,
                selected_points,
                bind_group,
            });
        }
    }

    /// GPU buffers for the selected faces, edges and points of one mesh.
    /// Selections that no longer fit the mesh (a face number past the end,
    /// say, after the mesh changed) are skipped rather than trusted.
    #[allow(clippy::type_complexity)]
    fn selected_parts(
        &self,
        scene: &Scene,
        node: modeler_core::NodeId,
        mesh: &Mesh,
    ) -> (
        Option<(wgpu::Buffer, u32)>,
        Option<(wgpu::Buffer, u32)>,
        Option<(wgpu::Buffer, u32)>,
    ) {
        use modeler_core::ElementKind;
        let point = |i: u32| {
            let p = mesh.positions[i as usize];
            [p.x, p.y, p.z]
        };
        let in_range = |i: u32| (i as usize) < mesh.positions.len();
        let mut faces: Vec<Vertex> = Vec::new();
        let mut edges: Vec<[f32; 6]> = Vec::new();
        let mut points: Vec<[f32; 3]> = Vec::new();
        for element in scene.selection().elements().filter(|e| e.node == node) {
            match element.kind {
                ElementKind::Face(f) if (f as usize) < mesh.faces.len() => {
                    push_face_triangles(mesh, f as usize, &mut faces)
                }
                ElementKind::Edge(a, b) if in_range(a) && in_range(b) => {
                    let (pa, pb) = (point(a), point(b));
                    edges.push([pa[0], pa[1], pa[2], pb[0], pb[1], pb[2]]);
                }
                ElementKind::Vertex(v) if in_range(v) => points.push(point(v)),
                _ => {}
            }
        }
        let upload = |label: &str, bytes: &[u8], count: usize| {
            (count > 0).then(|| {
                let buffer = upload_buffer(
                    &self.device,
                    &self.queue,
                    Some(label),
                    bytes,
                    wgpu::BufferUsages::VERTEX,
                );
                (buffer, count as u32)
            })
        };
        (
            upload("selected faces", bytemuck::cast_slice(&faces), faces.len()),
            upload("selected edges", bytemuck::cast_slice(&edges), edges.len()),
            upload(
                "selected points",
                bytemuck::cast_slice(&points),
                points.len(),
            ),
        )
    }

    /// Draw one frame into `target`, which must be `size` pixels and use the
    /// format given to [`Renderer::new`].
    pub fn render(
        &mut self,
        target: &wgpu::TextureView,
        size: (u32, u32),
        camera: &OrbitCamera,
        settings: &ViewportSettings,
    ) {
        let size = (size.0.max(1), size.1.max(1));
        self.ensure_depth(size);
        self.write_camera(size, camera, settings);

        let overlay_buffer = (!settings.overlay_lines.is_empty()).then(|| {
            upload_buffer(
                &self.device,
                &self.queue,
                Some("overlay lines"),
                bytemuck::cast_slice(&settings.overlay_lines),
                wgpu::BufferUsages::VERTEX,
            )
        });
        let depth = self.depth.as_ref().expect("created above");
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport frame"),
            });
        {
            let [r, g, b] = settings.background;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.camera_bind_group, &[]);

            if settings.mode != DisplayMode::Wireframe {
                pass.set_pipeline(&self.solid_pipeline);
                for object in &self.objects {
                    pass.set_bind_group(1, &object.bind_group, &[]);
                    pass.set_vertex_buffer(0, object.solid.slice(..));
                    pass.draw(0..object.solid_vertices, 0..1);
                }
            }
            if settings.mode != DisplayMode::Solid {
                pass.set_pipeline(&self.wire_pipeline);
                for object in &self.objects {
                    pass.set_bind_group(1, &object.bind_group, &[]);
                    pass.set_vertex_buffer(0, object.wire.slice(..));
                    pass.draw(0..object.wire_vertices, 0..1);
                }
            }
            // Selection highlights go on top of the surfaces, faces first so the
            // edges and points drawn over them stay visible.
            pass.set_pipeline(&self.highlight_face_pipeline);
            for object in &self.objects {
                if let Some((buffer, count)) = &object.selected_faces {
                    pass.set_bind_group(1, &object.bind_group, &[]);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..*count, 0..1);
                }
            }
            pass.set_pipeline(&self.highlight_edge_pipeline);
            for object in &self.objects {
                if let Some((buffer, count)) = &object.selected_edges {
                    pass.set_bind_group(1, &object.bind_group, &[]);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..6, 0..*count);
                }
            }
            pass.set_pipeline(&self.highlight_point_pipeline);
            for object in &self.objects {
                if let Some((buffer, count)) = &object.selected_points {
                    pass.set_bind_group(1, &object.bind_group, &[]);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..6, 0..*count);
                }
            }
            if settings.show_grid {
                pass.set_pipeline(&self.grid_pipeline);
                pass.draw(0..6, 0..1);
            }
            if let Some(buffer) = &overlay_buffer {
                pass.set_pipeline(&self.overlay_pipeline);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..6, 0..settings.overlay_lines.len() as u32);
            }
            if settings.selection_rect.is_some() {
                pass.set_pipeline(&self.rect_pipeline);
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit(Some(encoder.finish()));
    }

    fn ensure_depth(&mut self, size: (u32, u32)) {
        if self.depth.as_ref().is_some_and(|d| d.size == size) {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.depth = Some(DepthTarget {
            view: texture.create_view(&Default::default()),
            size,
        });
    }

    fn write_camera(&self, size: (u32, u32), camera: &OrbitCamera, settings: &ViewportSettings) {
        let aspect = size.0 as f32 / size.1 as f32;
        let eye = camera.eye();
        // A lamp that rides along with the camera: up and to the left of
        // where it is looking, so surfaces always get some shading depth.
        let light =
            (camera.forward() * -1.0 + camera.up() * 0.6 - camera.right() * 0.5).normalized();
        let wire_color = if settings.mode == DisplayMode::Wireframe {
            [0.85, 0.87, 0.9, 1.0]
        } else {
            [0.03, 0.03, 0.04, 1.0]
        };
        // The grid fades out well before the camera's far plane, and is
        // centred under the camera's target (snapped to whole hundreds, so
        // the lines never appear to slide when the view pans).
        let fade = (camera.distance * 14.0).max(60.0);
        let snap = |v: f32| (v / 100.0).round() * 100.0;
        let uniform = CameraUniform {
            view_proj: camera.view_projection(aspect).m,
            eye: [eye.x, eye.y, eye.z, 1.0],
            light_dir: [light.x, light.y, light.z, 0.0],
            wire_color,
            grid: [
                fade * 1.3,
                fade,
                snap(camera.target.x),
                snap(camera.target.z),
            ],
            viewport: [
                size.0 as f32,
                size.1 as f32,
                settings.selection_rect.is_some() as u8 as f32,
                0.0,
            ],
            rect: settings.selection_rect.unwrap_or([0.0; 4]),
        };
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&uniform));
    }
}

/// Split every polygon into triangles, giving each corner its face's own
/// direction so flat faces look flat (the faceted look modelers start with).
fn solid_vertices(mesh: &Mesh) -> Vec<Vertex> {
    let mut out = Vec::new();
    for face in 0..mesh.faces.len() {
        push_face_triangles(mesh, face, &mut out);
    }
    out
}

/// Append the triangles of one face, every corner carrying the face's direction.
fn push_face_triangles(mesh: &Mesh, face: usize, out: &mut Vec<Vertex>) {
    let corners = &mesh.faces[face];
    let n = mesh.face_normal(face);
    let normal = [n.x, n.y, n.z];
    let at = |c: u32| {
        let p: Vec3 = mesh.positions[c as usize];
        Vertex {
            position: [p.x, p.y, p.z],
            normal,
        }
    };
    for k in 1..corners.len().saturating_sub(1) {
        out.push(at(corners[0]));
        out.push(at(corners[k]));
        out.push(at(corners[k + 1]));
    }
}

/// Every distinct edge as a pair of points. An edge shared by two faces is
/// listed once, otherwise it would be drawn twice.
fn wire_vertices(mesh: &Mesh) -> Vec<[f32; 3]> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for face in &mesh.faces {
        for i in 0..face.len() {
            let (a, b) = (face[i], face[(i + 1) % face.len()]);
            if seen.insert((a.min(b), a.max(b))) {
                for c in [a, b] {
                    let p = mesh.positions[c as usize];
                    out.push([p.x, p.y, p.z]);
                }
            }
        }
    }
    out
}

fn transpose(m: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = m.m[r * 4 + c];
        }
    }
    Mat4 { m: out }
}

/// The colour selected objects are tinted towards. Violet, because no
/// object colour in [`palette`] is near it (the orange of an orange object
/// used to swallow an orange highlight), and it stays clear of the red, green
/// and blue gizmo axes and the red tint on inside-out faces. The selected-face
/// colour in `shader.wgsl` (`fs_hl_face`) uses the same value.
const SELECTION_TINT: [f32; 3] = [0.72, 0.2, 1.0];

/// Selected objects are tinted towards [`SELECTION_TINT`]; the active one
/// (the one the properties panel would show) more strongly.
fn shade_for_selection(base: [f32; 4], scene: &Scene, id: modeler_core::NodeId) -> [f32; 4] {
    let selection = scene.selection();
    if !selection.contains_node(id) {
        return base;
    }
    let strength = if selection.active() == Some(id) {
        0.75
    } else {
        0.5
    };
    let tint = SELECTION_TINT;
    [
        base[0] + (tint[0] - base[0]) * strength,
        base[1] + (tint[1] - base[1]) * strength,
        base[2] + (tint[2] - base[2]) * strength,
        base[3],
    ]
}

/// A gentle colour per object so neighbours are easy to tell apart.
fn palette(index: u32) -> [f32; 4] {
    const COLORS: [[f32; 4]; 6] = [
        [0.62, 0.64, 0.68, 1.0],
        [0.80, 0.55, 0.38, 1.0],
        [0.42, 0.62, 0.80, 1.0],
        [0.55, 0.75, 0.50, 1.0],
        [0.78, 0.50, 0.65, 1.0],
        [0.80, 0.74, 0.40, 1.0],
    ];
    COLORS[index as usize % COLORS.len()]
}

/// Make a buffer holding `contents`.
///
/// This writes through the queue rather than mapping the buffer at creation.
/// Mapping at creation is what `create_buffer_init` does, and in browsers it
/// failed on the second upload ("size is too large for the implementation").
/// Writing through the queue works the same on every backend.
fn upload_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: Option<&str>,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    // Writes must be a multiple of four bytes long.
    let size = (contents.len() as u64).div_ceil(4) * 4;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label,
        size: size.max(4),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if size as usize == contents.len() {
        queue.write_buffer(&buffer, 0, contents);
    } else {
        let mut padded = contents.to_vec();
        padded.resize(size as usize, 0);
        queue.write_buffer(&buffer, 0, &padded);
    }
    buffer
}
