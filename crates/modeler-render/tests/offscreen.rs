//! Renders real frames on whatever GPU is available (a software one is fine)
//! and checks the pixels. If the machine has no graphics adapter at all the
//! tests report that and pass, unless MODELER_REQUIRE_GPU is set.

use modeler_core::{primitives, Command, History, Node, Scene, Transform, Vec3};
use modeler_render::{DisplayMode, HeadlessGpu, OrbitCamera, Renderer, ViewportSettings};

const W: u32 = 320;
const H: u32 = 240;

fn gpu() -> Option<HeadlessGpu> {
    match pollster::block_on(HeadlessGpu::new()) {
        Ok(gpu) => Some(gpu),
        Err(e) => {
            assert!(
                std::env::var_os("MODELER_REQUIRE_GPU").is_none(),
                "GPU required but unavailable: {e}"
            );
            eprintln!("skipping: {e}");
            None
        }
    }
}

/// Add a 2x2x2 cube centred at `at`. Each node's colour comes from its id,
/// so the order cubes are added in decides which colour each one gets.
fn add_cube(scene: &mut Scene, at: Vec3) {
    let id = scene.allocate_id();
    History::new()
        .execute(
            scene,
            Command::AddNode(Node {
                id,
                name: "cube".into(),
                parent: None,
                transform: Transform::from_translation(at),
                mesh: Some(primitives::cuboid(Vec3::new(2.0, 2.0, 2.0))),
            }),
        )
        .unwrap();
}

fn cube_scene() -> Scene {
    let mut scene = Scene::new();
    add_cube(&mut scene, Vec3::ZERO);
    scene
}

/// Camera on the +z axis looking straight at the origin, so the cube's front
/// face fills the middle of the image.
fn front_camera() -> OrbitCamera {
    OrbitCamera {
        yaw: 0.0,
        pitch: 0.0,
        distance: 6.0,
        ..Default::default()
    }
}

fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

fn brightness(p: [u8; 3]) -> u32 {
    p.iter().map(|&c| c as u32).sum()
}

fn render(r: &mut Renderer, mode: DisplayMode, grid: bool) -> Vec<u8> {
    let settings = ViewportSettings {
        mode,
        show_grid: grid,
        ..Default::default()
    };
    r.render_to_rgba(W, H, &front_camera(), &settings)
}

#[test]
fn solid_cube_fills_the_middle_and_the_corner_is_background() {
    let Some(gpu) = gpu() else { return };
    let mut r = gpu.renderer();
    r.set_scene(&cube_scene());
    let img = render(&mut r, DisplayMode::Solid, false);
    let centre = pixel(&img, W / 2, H / 2);
    let corner = pixel(&img, 2, 2);
    // Background is dark; a lit cube face is clearly brighter.
    assert!(
        brightness(centre) > brightness(corner) + 150,
        "{centre:?} vs {corner:?}"
    );
}

#[test]
fn wireframe_leaves_the_inside_of_the_cube_empty() {
    let Some(gpu) = gpu() else { return };
    let mut r = gpu.renderer();
    r.set_scene(&cube_scene());
    let solid = render(&mut r, DisplayMode::Solid, false);
    let wire = render(&mut r, DisplayMode::Wireframe, false);
    let centre_solid = pixel(&solid, W / 2, H / 2);
    let centre_wire = pixel(&wire, W / 2, H / 2);
    let corner = pixel(&wire, 2, 2);
    assert_eq!(
        centre_wire, corner,
        "wireframe interior should be background"
    );
    assert_ne!(centre_solid, centre_wire);
    // ...but the edges themselves must be drawn: some pixels are bright.
    let drawn = wire
        .chunks(4)
        .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 300)
        .count();
    assert!(drawn > 100, "only {drawn} wire pixels");
}

#[test]
fn the_grid_draws_only_when_asked_and_works_with_an_empty_scene() {
    let Some(gpu) = gpu() else { return };
    let mut r = gpu.renderer();
    r.set_scene(&Scene::new());
    let camera = OrbitCamera::default();
    let mut frame = |show_grid| {
        let settings = ViewportSettings {
            show_grid,
            ..Default::default()
        };
        r.render_to_rgba(W, H, &camera, &settings)
    };
    let on = frame(true);
    let off = frame(false);
    assert_ne!(on, off, "grid should change the image");
    // With the grid off, every pixel is the flat background colour.
    let first = pixel(&off, 0, 0);
    assert!(off.chunks(4).all(|p| p[..3] == first));
}

#[test]
fn a_near_object_hides_a_far_one_whatever_order_they_were_added_in() {
    let Some(gpu) = gpu() else { return };
    // The near cube is added FIRST, so it is also drawn first. Without a
    // working depth test the far cube, drawn second, would paint over it.
    let mut both = Scene::new();
    add_cube(&mut both, Vec3::new(0.0, 0.0, 0.0)); // near: id 0
    add_cube(&mut both, Vec3::new(0.0, 0.0, -3.0)); // far: id 1
    let near_alone = cube_scene(); // a lone cube also gets id 0, so the same colour

    let mut r = gpu.renderer();
    r.set_scene(&both);
    let with_far = render(&mut r, DisplayMode::Solid, false);
    r.set_scene(&near_alone);
    let without_far = render(&mut r, DisplayMode::Solid, false);
    assert_eq!(
        pixel(&with_far, W / 2, H / 2),
        pixel(&without_far, W / 2, H / 2)
    );
}

#[test]
fn changing_the_image_size_between_frames_works() {
    let Some(gpu) = gpu() else { return };
    let mut r = gpu.renderer();
    r.set_scene(&cube_scene());
    let cam = front_camera();
    let s = ViewportSettings::default();
    let small = r.render_to_rgba(64, 48, &cam, &s);
    let big = r.render_to_rgba(200, 150, &cam, &s);
    assert_eq!(small.len(), 64 * 48 * 4);
    assert_eq!(big.len(), 200 * 150 * 4);
}
