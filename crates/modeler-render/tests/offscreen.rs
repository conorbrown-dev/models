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

#[test]
fn a_selected_object_is_drawn_tinted_violet() {
    let Some(gpu) = gpu() else { return };
    let mut scene = cube_scene();
    let id = scene.nodes().next().unwrap().id;
    let mut r = gpu.renderer();

    r.set_scene(&scene);
    let plain = pixel(&render(&mut r, DisplayMode::Solid, false), W / 2, H / 2);

    let mut history = History::new();
    let chosen = scene
        .selection()
        .with_node(id, modeler_core::SelectOp::Replace);
    history.select(&mut scene, chosen).unwrap();
    r.set_scene(&scene);
    let tinted = pixel(&render(&mut r, DisplayMode::Solid, false), W / 2, H / 2);

    // Violet means plenty of blue and red and little green; the plain grey
    // cube has all three about equal.
    let [red, green, blue] = tinted.map(i32::from);
    assert!(blue - green > 60 && red - green > 40, "{tinted:?}");
    assert!((plain[1] as i32 - plain[2] as i32).abs() < 30, "{plain:?}");

    history.undo(&mut scene).unwrap();
    r.set_scene(&scene);
    assert_eq!(
        pixel(&render(&mut r, DisplayMode::Solid, false), W / 2, H / 2),
        plain
    );
}

#[test]
fn clicking_the_pixel_a_cube_is_drawn_at_selects_that_cube() {
    // The whole chain: draw a frame, take a pixel where the cube appears,
    // turn it into a ray with the same camera, and pick.
    let Some(gpu) = gpu() else { return };
    let scene = cube_scene();
    let id = scene.nodes().next().unwrap().id;
    let mut r = gpu.renderer();
    r.set_scene(&scene);
    let cam = front_camera();
    let img = r.render_to_rgba(
        W,
        H,
        &cam,
        &ViewportSettings {
            show_grid: false,
            ..Default::default()
        },
    );
    let background = pixel(&img, 2, 2);

    let hit_ray = |x: u32, y: u32| {
        cam.pick_ray(x as f32 + 0.5, y as f32 + 0.5, W as f32, H as f32)
            .unwrap()
    };
    // Every pixel that shows the cube picks it, and every background pixel picks nothing.
    let mut agree = 0;
    let mut total = 0;
    for y in (0..H).step_by(7) {
        for x in (0..W).step_by(7) {
            let drawn = pixel(&img, x, y) != background;
            let picked = modeler_core::pick_node(&scene, &hit_ray(x, y)).map(|h| h.node);
            total += 1;
            if drawn == picked.is_some() {
                agree += 1;
            }
            if let Some(n) = picked {
                assert_eq!(n, id);
            }
        }
    }
    // Allow a sliver of disagreement for pixels on the cube's anti-aliased-free edge.
    assert!(agree * 100 >= total * 98, "{agree}/{total} agree");
}

// ---- selected points, edges and faces ----------------------------------------

mod highlights {
    use super::*;
    use modeler_core::{Element, ElementKind, SelectOp};

    /// The pixel a world point lands on, for the front camera.
    fn screen(p: Vec3) -> (u32, u32) {
        let s = front_camera()
            .view_projection(W as f32 / H as f32)
            .project_point(p)
            .unwrap();
        (
            ((s.x + 1.0) * 0.5 * W as f32) as u32,
            ((1.0 - s.y) * 0.5 * H as f32) as u32,
        )
    }

    fn at(x: u32, y: u32, dx: i32, dy: i32) -> (u32, u32) {
        ((x as i32 + dx) as u32, (y as i32 + dy) as u32)
    }

    fn vertex_at(scene: &Scene, p: Vec3) -> u32 {
        let mesh = scene.nodes().next().unwrap().mesh.as_ref().unwrap();
        mesh.positions
            .iter()
            .position(|q| q.approx_eq(p, 1e-4))
            .expect("no such corner") as u32
    }

    /// Render the cube with and without the given parts selected.
    fn before_and_after(kinds: &[ElementKind]) -> (Vec<u8>, Vec<u8>) {
        let gpu = gpu().expect("these tests need a GPU");
        let mut scene = cube_scene();
        let id = scene.nodes().next().unwrap().id;
        let mut r = gpu.renderer();
        r.set_scene(&scene);
        let before = render(&mut r, DisplayMode::Solid, false);

        let mut history = History::new();
        let mut chosen = scene.selection().clone();
        for &kind in kinds {
            chosen = chosen.with_element(Element { node: id, kind }, SelectOp::Add);
        }
        history.select(&mut scene, chosen).unwrap();
        r.set_scene(&scene);
        (before, render(&mut r, DisplayMode::Solid, false))
    }

    fn changed(a: &[u8], b: &[u8], (x, y): (u32, u32)) -> bool {
        let (p, q) = (pixel(a, x, y), pixel(b, x, y));
        p.iter()
            .zip(q)
            .map(|(&u, v)| (u as i32 - v as i32).abs())
            .sum::<i32>()
            > 60
    }

    #[test]
    fn a_selected_corner_is_marked_but_only_in_a_small_square() {
        if gpu().is_none() {
            return;
        }
        let scene = cube_scene();
        let corner = Vec3::new(1.0, 1.0, 1.0);
        let v = vertex_at(&scene, corner);
        let (before, after) = before_and_after(&[ElementKind::Vertex(v)]);
        let (x, y) = screen(corner);
        assert!(changed(&before, &after, (x, y)), "corner not marked");
        // A few pixels in (inside the square) and well outside it.
        assert!(changed(&before, &after, at(x, y, -3, 3)));
        assert!(
            !changed(&before, &after, at(x, y, -14, 14)),
            "square is too big"
        );
        // Nothing elsewhere on the cube.
        assert!(!changed(&before, &after, (W / 2, H / 2)));
    }

    #[test]
    fn a_selected_edge_is_a_thin_line_along_its_length() {
        if gpu().is_none() {
            return;
        }
        let scene = cube_scene();
        // The top edge of the front face.
        let a = vertex_at(&scene, Vec3::new(-1.0, 1.0, 1.0));
        let b = vertex_at(&scene, Vec3::new(1.0, 1.0, 1.0));
        let (before, after) = before_and_after(&[ElementKind::edge(a, b)]);
        let (mx, my) = screen(Vec3::new(0.0, 1.0, 1.0));
        assert!(changed(&before, &after, (mx, my)), "edge middle not marked");
        assert!(
            changed(&before, &after, at(mx, my, 25, 0)),
            "edge not marked along its length"
        );
        assert!(changed(&before, &after, at(mx, my, -25, 0)));
        assert!(
            !changed(&before, &after, at(mx, my, 0, 12)),
            "line is too thick"
        );
        assert!(
            !changed(&before, &after, at(mx, my, 0, -12)),
            "line is too thick"
        );
    }

    #[test]
    fn a_selected_face_is_tinted_all_over_and_nothing_else_is() {
        if gpu().is_none() {
            return;
        }
        let scene = cube_scene();
        let mesh = scene.nodes().next().unwrap().mesh.as_ref().unwrap();
        let front = (0..mesh.faces.len())
            .find(|&f| {
                mesh.face_normal(f)
                    .approx_eq(Vec3::new(0.0, 0.0, 1.0), 1e-5)
            })
            .unwrap() as u32;
        let (before, after) = before_and_after(&[ElementKind::Face(front)]);
        for (dx, dy) in [(0, 0), (30, 20), (-30, -20), (40, -40)] {
            assert!(
                changed(&before, &after, at(W / 2, H / 2, dx, dy)),
                "({dx},{dy})"
            );
        }
        // The background is untouched.
        assert!(!changed(&before, &after, (3, 3)));
        assert!(!changed(&before, &after, (W - 3, H - 3)));
    }

    #[test]
    fn a_corner_on_the_far_side_is_hidden_behind_the_cube() {
        if gpu().is_none() {
            return;
        }
        let scene = cube_scene();
        let behind = Vec3::new(1.0, 1.0, -1.0);
        let v = vertex_at(&scene, behind);
        let (before, after) = before_and_after(&[ElementKind::Vertex(v)]);
        let (x, y) = screen(behind);
        // The far corner projects inside the front face, which hides it.
        assert!(
            !changed(&before, &after, (x, y)),
            "far corner shows through the cube"
        );
    }

    #[test]
    fn selections_that_no_longer_fit_the_mesh_are_ignored() {
        if gpu().is_none() {
            return;
        }
        let (before, after) = before_and_after(&[
            ElementKind::Vertex(9_999),
            ElementKind::Face(9_999),
            ElementKind::edge(1, 9_999),
        ]);
        assert_eq!(before, after);
    }
}

#[test]
fn selection_rectangle_has_a_bright_border_and_a_faint_fill() {
    let Some(gpu) = gpu() else { return };
    let mut r = gpu.renderer();
    r.set_scene(&Scene::new());
    let settings = |rect| ViewportSettings {
        show_grid: false,
        selection_rect: rect,
        ..Default::default()
    };
    let plain = r.render_to_rgba(W, H, &front_camera(), &settings(None));
    let boxed = r.render_to_rgba(
        W,
        H,
        &front_camera(),
        &settings(Some([-0.5, -0.2, 0.5, 0.6])),
    );
    // The box runs from a quarter to three quarters of the way across, and
    // from 20% to 60% of the way down (the screen's y runs upward).
    let (left, right, top, bottom) = (W / 4, 3 * W / 4, H / 5, 3 * H / 5);
    // Border: bright orange, on every side.
    for (x, y) in [
        (left, H / 2),
        (right - 1, H / 2),
        (W / 2, top),
        (W / 2, bottom - 1),
    ] {
        let p = pixel(&boxed, x, y);
        assert!(
            brightness(p) > brightness(pixel(&plain, x, y)) + 300,
            "border at {x},{y}: {p:?}"
        );
    }
    // Fill: a faint tint, brighter than the background but far from the border.
    let mid = (top + bottom) / 2;
    let (fill, bg) = (pixel(&boxed, W / 2, mid), pixel(&plain, W / 2, mid));
    assert!(brightness(fill) > brightness(bg) + 5 && brightness(fill) < brightness(bg) + 150);
    // Outside the box nothing changes.
    for (x, y) in [
        (5, 5),
        (W - 5, H - 5),
        (left - 10, H / 2),
        (W / 2, bottom + 10),
    ] {
        assert_eq!(
            pixel(&boxed, x, y),
            pixel(&plain, x, y),
            "outside at {x},{y}"
        );
    }
}

#[test]
fn overlay_lines_draw_on_top_of_everything_with_their_own_colour_and_width() {
    use modeler_render::OverlayLine;
    let Some(gpu) = gpu() else { return };
    let mut r = gpu.renderer();
    r.set_scene(&cube_scene());
    let line = |a: [f32; 3], b: [f32; 3], color, width_px| OverlayLine {
        a,
        b,
        color,
        width_px,
    };
    let with = |lines: Vec<OverlayLine>, r: &mut Renderer| {
        r.render_to_rgba(
            W,
            H,
            &front_camera(),
            &ViewportSettings {
                show_grid: false,
                overlay_lines: lines,
                ..Default::default()
            },
        )
    };
    let plain = with(vec![], &mut r);
    // A thick red line passing *behind* the cube (z = -5) across the middle.
    let img = with(
        vec![line(
            [-4.0, 0.0, -5.0],
            [4.0, 0.0, -5.0],
            [1.0, 0.0, 0.0, 1.0],
            8.0,
        )],
        &mut r,
    );
    let red = |p: [u8; 3]| p[0] > 200 && p[1] < 60 && p[2] < 60;
    assert!(
        red(pixel(&img, W / 2, H / 2)),
        "{:?}",
        pixel(&img, W / 2, H / 2)
    );
    assert!(red(pixel(&img, 80, H / 2)));
    // Its thickness: a few pixels either way of the middle row, not more.
    assert!(red(pixel(&img, W / 2, H / 2 - 2)));
    assert!(!red(pixel(&img, W / 2, H / 2 - 12)));
    // Elsewhere nothing changed.
    assert_eq!(pixel(&img, W / 2, 10), pixel(&plain, W / 2, 10));
    // Half-transparent colour blends with what is underneath.
    let faint = with(
        vec![line(
            [-4.0, 0.0, -5.0],
            [4.0, 0.0, -5.0],
            [1.0, 0.0, 0.0, 0.5],
            8.0,
        )],
        &mut r,
    );
    let (p, q) = (pixel(&faint, 80, H / 2), pixel(&plain, 80, H / 2));
    assert!(p[0] > q[0] && p[0] < 255 && !red(p), "{p:?} vs {q:?}");
    // A line with an end behind the camera is simply skipped.
    let skipped = with(
        vec![line(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 50.0],
            [1.0, 0.0, 0.0, 1.0],
            8.0,
        )],
        &mut r,
    );
    assert_eq!(skipped, plain);
}
