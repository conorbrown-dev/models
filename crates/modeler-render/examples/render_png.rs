//! Render the demo scene offscreen and write PNGs, so the renderer can be
//! checked by eye on a machine with no display.
//!
//!     cargo run -p modeler-render --example render_png -- <output dir>

use modeler_render::{demo::demo_scene, DisplayMode, HeadlessGpu, OrbitCamera, ViewportSettings};
use std::path::PathBuf;

fn main() {
    let out_dir: PathBuf = std::env::args_os()
        .nth(1)
        .map(Into::into)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&out_dir).expect("cannot create output directory");

    let gpu = pollster::block_on(HeadlessGpu::new()).expect("no GPU");
    println!("adapter: {}", gpu.adapter_name);
    let mut renderer = gpu.renderer();
    renderer.set_scene(&demo_scene());

    let camera = OrbitCamera {
        target: modeler_core::Vec3::new(0.0, 0.8, 0.0),
        distance: 12.0,
        yaw: 0.5,
        pitch: 0.4,
        ..Default::default()
    };

    for (name, mode) in [
        ("solid", DisplayMode::Solid),
        ("wireframe", DisplayMode::Wireframe),
        ("solid_wire", DisplayMode::SolidWithWireframe),
    ] {
        let settings = ViewportSettings {
            mode,
            ..Default::default()
        };
        let (w, h) = (960, 600);
        let pixels = renderer.render_to_rgba(w, h, &camera, &settings);
        let path = out_dir.join(format!("{name}.png"));
        image::save_buffer(&path, &pixels, w, h, image::ColorType::Rgba8).expect("write png");
        println!("wrote {}", path.display());
    }
}
