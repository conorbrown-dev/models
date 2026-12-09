//! Picking: working out what is under the mouse by shooting a ray from the
//! camera into the scene.
//!
//! A click on the screen means "the first thing along this line of sight".
//! The line starts at the camera and passes through the clicked pixel. We
//! test it against every object's triangles and keep the closest hit.
//!
//! Surfaces are hit from either side, matching what the viewport draws
//! (it shows both sides of a face).

use crate::history::History;
use crate::math::{Mat4, Vec3};
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::{Element, ElementKind, SelectOp};

/// A line of sight: a start point and a direction (always unit length).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

impl Ray {
    pub fn new(origin: Vec3, direction: Vec3) -> Ray {
        Ray {
            origin,
            direction: direction.normalized(),
        }
    }

    pub fn at(&self, distance: f32) -> Vec3 {
        self.origin + self.direction * distance
    }

    /// The ray through a spot on the screen.
    ///
    /// `x` and `y` are screen coordinates scaled to run from -1 to 1:
    /// `(-1, -1)` is the bottom-left corner, `(1, 1)` the top-right and
    /// `(0, 0)` the middle. `view_projection` is the camera's combined
    /// view and lens matrix. We take the spot on the nearest visible plane
    /// and the spot on the farthest, and the ray runs from one to the other.
    pub fn from_screen(view_projection: &Mat4, x: f32, y: f32) -> Option<Ray> {
        let inverse = view_projection.inverse()?;
        // Depth 0 is the near plane and depth 1 the far plane (the
        // convention the renderer's lens matrix uses).
        let near = inverse.project_point(Vec3::new(x, y, 0.0))?;
        let far = inverse.project_point(Vec3::new(x, y, 1.0))?;
        if (far - near).length() < 1e-9 {
            return None;
        }
        Some(Ray::new(near, far - near))
    }

    /// The same ray seen from inside a transformed object. `world_to_local`
    /// is the inverse of the object's world matrix. The direction is left
    /// un-normalised on purpose: that keeps a given "distance along the ray"
    /// meaning the same point in both spaces, even when the object is
    /// stretched.
    fn in_local_space(self, world_to_local: &Mat4) -> (Vec3, Vec3) {
        (
            world_to_local.transform_point(self.origin),
            world_to_local.transform_vector(self.direction),
        )
    }
}

/// How far along the ray a triangle is hit, if at all.
///
/// Any point on the ray is `origin + distance * direction`. A point is on the
/// triangle's flat surface and inside its three edges only for certain
/// distances; we solve for that distance directly. No hit is reported for
/// triangles behind the start, parallel to the ray, or edge-on.
fn ray_triangle(origin: Vec3, dir: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    const EPS: f32 = 1e-9;
    let ab = b - a;
    let ac = c - a;
    let p = dir.cross(ac);
    let det = ab.dot(p);
    if det.abs() < EPS {
        return None; // ray runs parallel to the triangle
    }
    let inv = 1.0 / det;
    let from_a = origin - a;
    // How far across the triangle (along ab, then along ac) the hit lies.
    let u = from_a.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = from_a.cross(ab);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = ac.dot(q) * inv;
    (t > EPS).then_some(t)
}

/// The nearest face of one mesh that a ray hits, in the mesh's own space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshHit {
    pub face: u32,
    /// Distance along the (possibly un-normalised) ray you passed in.
    pub distance: f32,
}

/// Closest face hit, with the ray given in the mesh's own space.
/// Faces with more than three corners are cut into a fan of triangles from
/// their first corner, the same way the renderer draws them.
fn pick_mesh_local(mesh: &Mesh, origin: Vec3, dir: Vec3) -> Option<MeshHit> {
    let mut best: Option<MeshHit> = None;
    for (face, corners) in mesh.faces.iter().enumerate() {
        let at = |i: usize| mesh.positions[corners[i] as usize];
        for k in 1..corners.len().saturating_sub(1) {
            if let Some(t) = ray_triangle(origin, dir, at(0), at(k), at(k + 1)) {
                if best.is_none_or(|b| t < b.distance) {
                    best = Some(MeshHit {
                        face: face as u32,
                        distance: t,
                    });
                }
            }
        }
    }
    best
}

/// Closest face hit by a ray, with the ray and mesh in the same space.
pub fn pick_mesh(mesh: &Mesh, ray: &Ray) -> Option<MeshHit> {
    pick_mesh_local(mesh, ray.origin, ray.direction)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneHit {
    pub node: NodeId,
    pub face: u32,
    /// Distance from the ray's start, in world units.
    pub distance: f32,
    /// Where it was hit, in world space.
    pub point: Vec3,
}

/// The nearest thing in the scene under a ray, if anything.
pub fn pick_node(scene: &Scene, ray: &Ray) -> Option<SceneHit> {
    let mut best: Option<SceneHit> = None;
    for node in scene.nodes() {
        let Some(mesh) = &node.mesh else { continue };
        let Ok(world) = scene.world_matrix(node.id) else {
            continue;
        };
        // An object flattened to nothing cannot be hit (and cannot be
        // moved back into world space either).
        let Some(world_to_local) = world.inverse() else {
            continue;
        };
        let (origin, dir) = ray.in_local_space(&world_to_local);
        if let Some(hit) = pick_mesh_local(mesh, origin, dir) {
            // The ray in local space moves through the same points as the
            // world ray at the same distance, so the distance carries over.
            if best.is_none_or(|b| hit.distance < b.distance) {
                best = Some(SceneHit {
                    node: node.id,
                    face: hit.face,
                    distance: hit.distance,
                    point: ray.at(hit.distance),
                });
            }
        }
    }
    best
}

/// What kind of mesh part a click should choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickMode {
    /// The whole object.
    Object,
    Vertex,
    Edge,
    Face,
}

/// What a click chose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub node: NodeId,
    /// `None` when the whole object was chosen.
    pub element: Option<ElementKind>,
    pub hit: SceneHit,
}

/// Work out what a click chose.
///
/// The ray finds the face under the cursor. For points and edges we then
/// choose, among that face's own corners and sides, the one nearest to
/// where the ray landed. (So you can only choose parts of the face you can
/// actually see under the cursor; there is no "near miss" tolerance yet.)
pub fn pick(scene: &Scene, ray: &Ray, mode: PickMode) -> Option<Pick> {
    let hit = pick_node(scene, ray)?;
    let node = scene.get(hit.node)?;
    let mesh = node.mesh.as_ref()?;
    let element = match mode {
        PickMode::Object => None,
        PickMode::Face => Some(ElementKind::Face(hit.face)),
        PickMode::Vertex | PickMode::Edge => {
            let world = scene.world_matrix(hit.node).ok()?;
            let corners = &mesh.faces[hit.face as usize];
            let pos = |c: u32| world.transform_point(mesh.positions[c as usize]);
            if mode == PickMode::Vertex {
                let nearest = corners.iter().copied().min_by(|&a, &b| {
                    let da = (pos(a) - hit.point).length();
                    let db = (pos(b) - hit.point).length();
                    da.total_cmp(&db)
                })?;
                Some(ElementKind::Vertex(nearest))
            } else {
                let sides =
                    (0..corners.len()).map(|i| (corners[i], corners[(i + 1) % corners.len()]));
                let nearest = sides.min_by(|&(a, b), &(c, d)| {
                    let d1 = distance_to_segment(hit.point, pos(a), pos(b));
                    let d2 = distance_to_segment(hit.point, pos(c), pos(d));
                    d1.total_cmp(&d2)
                })?;
                Some(ElementKind::edge(nearest.0, nearest.1))
            }
        }
    };
    Some(Pick {
        node: hit.node,
        element,
        hit,
    })
}

/// How far a point is from the closest spot on a line segment.
fn distance_to_segment(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let len_sq = ab.dot(ab);
    if len_sq < 1e-18 {
        return (p - a).length();
    }
    // How far along the segment the nearest point is, from 0 (at a) to 1 (at b).
    let along = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (p - (a + ab * along)).length()
}

/// Handle a click: pick under the ray and run the selection change through
/// the history. Clicking empty space with [`SelectOp::Replace`] clears the
/// selection; with the other operations it changes nothing. A click that
/// would not change the selection records no history entry.
pub fn select_at(
    scene: &mut Scene,
    history: &mut History,
    ray: &Ray,
    mode: PickMode,
    op: SelectOp,
) -> Result<Option<Pick>, SceneError> {
    let picked = pick(scene, ray, mode);
    let current = scene.selection().clone();
    let next = match &picked {
        Some(p) => {
            let mut s = current.with_node(
                p.node,
                if mode == PickMode::Object {
                    op
                } else {
                    SelectOp::Add
                },
            );
            if let Some(kind) = p.element {
                s = s.with_element(Element { node: p.node, kind }, op);
            }
            s
        }
        None if op == SelectOp::Replace => current.cleared(),
        None => current.clone(),
    };
    if next != current {
        history.select(scene, next)?;
    }
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Command;
    use crate::math::{Quat, Transform};
    use crate::primitives;
    use crate::scene::Node;

    fn add(scene: &mut Scene, history: &mut History, mesh: Mesh, transform: Transform) -> NodeId {
        let id = scene.allocate_id();
        history
            .execute(
                scene,
                Command::AddNode(Node {
                    id,
                    name: "n".into(),
                    parent: None,
                    transform,
                    mesh: Some(mesh),
                }),
            )
            .unwrap();
        id
    }

    fn at(x: f32, y: f32, z: f32) -> Transform {
        Transform::from_translation(Vec3::new(x, y, z))
    }

    /// A ray from the +z side heading toward -z, aimed at (x, y).
    fn from_front(x: f32, y: f32) -> Ray {
        Ray::new(Vec3::new(x, y, 10.0), Vec3::new(0.0, 0.0, -1.0))
    }

    fn unit_cube_scene() -> (Scene, History, NodeId) {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            Transform::IDENTITY,
        );
        (scene, history, id)
    }

    // ---- ray against a triangle ------------------------------------------

    const A: Vec3 = Vec3::new(0.0, 0.0, 0.0);
    const B: Vec3 = Vec3::new(1.0, 0.0, 0.0);
    const C: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const DOWN: Vec3 = Vec3::new(0.0, 0.0, -1.0);

    #[test]
    fn a_ray_through_the_middle_of_a_triangle_hits_at_the_right_distance() {
        let t = ray_triangle(Vec3::new(0.25, 0.25, 4.0), DOWN, A, B, C).unwrap();
        assert!((t - 4.0).abs() < 1e-5);
    }

    #[test]
    fn rays_that_pass_beside_the_triangle_miss() {
        // Past the long edge, and off each side.
        for (x, y) in [(0.8, 0.8), (-0.1, 0.2), (0.2, -0.1)] {
            assert_eq!(ray_triangle(Vec3::new(x, y, 4.0), DOWN, A, B, C), None);
        }
    }

    #[test]
    fn a_triangle_behind_the_start_is_not_hit() {
        assert_eq!(
            ray_triangle(Vec3::new(0.25, 0.25, -4.0), DOWN, A, B, C),
            None
        );
    }

    #[test]
    fn a_ray_running_along_the_triangle_misses() {
        let along = Vec3::new(1.0, 0.0, 0.0);
        assert_eq!(
            ray_triangle(Vec3::new(-2.0, 0.2, 0.0), along, A, B, C),
            None
        );
    }

    #[test]
    fn the_back_of_a_triangle_is_hit_too() {
        let t = ray_triangle(
            Vec3::new(0.25, 0.25, -4.0),
            Vec3::new(0.0, 0.0, 1.0),
            A,
            B,
            C,
        );
        assert!((t.unwrap() - 4.0).abs() < 1e-5);
    }

    // ---- ray through the screen ------------------------------------------

    #[test]
    fn the_ray_through_the_middle_of_the_screen_follows_the_camera() {
        let eye = Vec3::new(0.0, 0.0, 6.0);
        let vp = Mat4::perspective(0.8, 1.5, 0.1, 100.0).mul(&Mat4::look_at(
            eye,
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ));
        let ray = Ray::from_screen(&vp, 0.0, 0.0).unwrap();
        assert!(ray.direction.approx_eq(Vec3::new(0.0, 0.0, -1.0), 1e-4));
        // Starts on the near plane: 0.1 in front of the camera.
        assert!(ray.origin.approx_eq(Vec3::new(0.0, 0.0, 5.9), 1e-3));
    }

    #[test]
    fn a_point_projected_to_the_screen_is_picked_back_at_the_same_spot() {
        let (scene, _, _) = unit_cube_scene();
        let vp = Mat4::perspective(0.8, 1.5, 0.1, 100.0).mul(&Mat4::look_at(
            Vec3::new(2.0, 1.5, 4.0),
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ));
        // A spot on the cube's front (+z) face.
        let target = Vec3::new(0.2, -0.1, 0.5);
        let screen = vp.project_point(target).unwrap();
        let ray = Ray::from_screen(&vp, screen.x, screen.y).unwrap();
        let hit = pick_node(&scene, &ray).expect("should hit the cube");
        assert!(hit.point.approx_eq(target, 1e-3), "{:?}", hit.point);
    }

    // ---- ray against a mesh and the scene ---------------------------------

    #[test]
    fn a_ray_at_a_cube_hits_the_face_turned_toward_it() {
        let mesh = primitives::cuboid(Vec3::ONE);
        let hit = pick_mesh(&mesh, &from_front(0.1, 0.1)).unwrap();
        assert!((hit.distance - 9.5).abs() < 1e-4); // front face is at z = 0.5
        assert!(mesh
            .face_normal(hit.face as usize)
            .approx_eq(Vec3::new(0.0, 0.0, 1.0), 1e-5));
        assert_eq!(pick_mesh(&mesh, &from_front(2.0, 0.0)), None);
    }

    #[test]
    fn the_nearer_of_two_objects_wins_whatever_order_they_were_added_in() {
        let mut scene = Scene::new();
        let mut history = History::new();
        // Far one first, near one second, so adding order cannot explain it.
        add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            at(0.0, 0.0, -3.0),
        );
        let near = add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            at(0.0, 0.0, 2.0),
        );
        let hit = pick_node(&scene, &from_front(0.0, 0.0)).unwrap();
        assert_eq!(hit.node, near);
        assert!((hit.distance - 7.5).abs() < 1e-4);
        assert!(hit.point.approx_eq(Vec3::new(0.0, 0.0, 2.5), 1e-4));
    }

    #[test]
    fn moved_objects_are_hit_where_they_are_not_where_they_were() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            at(5.0, 0.0, 0.0),
        );
        assert_eq!(pick_node(&scene, &from_front(0.0, 0.0)), None);
        assert_eq!(pick_node(&scene, &from_front(5.0, 0.0)).unwrap().node, id);
    }

    #[test]
    fn stretched_objects_are_hit_across_their_stretched_size() {
        let mut scene = Scene::new();
        let mut history = History::new();
        // A unit cube stretched to twice the width: now spans x from -1 to 1.
        let t = Transform {
            scale: Vec3::new(2.0, 1.0, 1.0),
            ..Transform::IDENTITY
        };
        add(&mut scene, &mut history, primitives::cuboid(Vec3::ONE), t);
        let hit = pick_node(&scene, &from_front(0.9, 0.0)).expect("inside the stretched width");
        assert!(hit.point.approx_eq(Vec3::new(0.9, 0.0, 0.5), 1e-4));
        assert_eq!(pick_node(&scene, &from_front(1.1, 0.0)), None);
    }

    #[test]
    fn rotated_objects_are_hit_where_they_now_are() {
        let mut scene = Scene::new();
        let mut history = History::new();
        // A long thin bar lying along x, then turned a quarter-turn about z so
        // it stands up along y.
        let t = Transform {
            rotation: Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2),
            ..Transform::IDENTITY
        };
        add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::new(4.0, 0.5, 0.5)),
            t,
        );
        assert!(pick_node(&scene, &from_front(0.0, 1.8)).is_some());
        assert_eq!(pick_node(&scene, &from_front(1.8, 0.0)), None);
    }

    #[test]
    fn children_are_hit_where_the_parent_carries_them() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let parent = add(&mut scene, &mut history, Mesh::new(), at(10.0, 0.0, 0.0));
        let child = scene.allocate_id();
        history
            .execute(
                &mut scene,
                Command::AddNode(Node {
                    id: child,
                    name: "child".into(),
                    parent: Some(parent),
                    transform: at(0.0, 2.0, 0.0),
                    mesh: Some(primitives::cuboid(Vec3::ONE)),
                }),
            )
            .unwrap();
        assert_eq!(
            pick_node(&scene, &from_front(10.0, 2.0)).unwrap().node,
            child
        );
    }

    #[test]
    fn an_object_squashed_flat_is_skipped_without_trouble() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let flat = Transform {
            scale: Vec3::new(1.0, 0.0, 1.0),
            ..Transform::IDENTITY
        };
        add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            flat,
        );
        assert_eq!(pick_node(&scene, &from_front(0.0, 0.0)), None);
    }

    // ---- choosing parts of a mesh -----------------------------------------

    #[test]
    fn clicking_near_a_corner_chooses_that_corner() {
        let (scene, _, id) = unit_cube_scene();
        // Near the top-right corner of the front face, which is (0.5, 0.5, 0.5).
        let p = pick(&scene, &from_front(0.4, 0.4), PickMode::Vertex).unwrap();
        let Some(ElementKind::Vertex(v)) = p.element else {
            panic!("expected a vertex, got {:?}", p.element)
        };
        let mesh = scene.get(id).unwrap().mesh.as_ref().unwrap();
        assert!(mesh.positions[v as usize].approx_eq(Vec3::new(0.5, 0.5, 0.5), 1e-5));
    }

    #[test]
    fn clicking_near_a_side_chooses_that_edge() {
        let (scene, _, id) = unit_cube_scene();
        // Close to the top edge of the front face (y = 0.5, z = 0.5).
        let p = pick(&scene, &from_front(0.0, 0.45), PickMode::Edge).unwrap();
        let Some(ElementKind::Edge(a, b)) = p.element else {
            panic!("expected an edge, got {:?}", p.element)
        };
        let mesh = scene.get(id).unwrap().mesh.as_ref().unwrap();
        let (pa, pb) = (mesh.positions[a as usize], mesh.positions[b as usize]);
        for q in [pa, pb] {
            assert!(
                (q.y - 0.5).abs() < 1e-5 && (q.z - 0.5).abs() < 1e-5,
                "{q:?}"
            );
        }
        assert!((pa.x - pb.x).abs() > 0.9); // runs the full width
    }

    #[test]
    fn face_mode_chooses_the_face_under_the_cursor() {
        let (scene, _, id) = unit_cube_scene();
        let p = pick(&scene, &from_front(0.0, 0.0), PickMode::Face).unwrap();
        let Some(ElementKind::Face(f)) = p.element else {
            panic!("expected a face")
        };
        let mesh = scene.get(id).unwrap().mesh.as_ref().unwrap();
        assert!(mesh
            .face_normal(f as usize)
            .approx_eq(Vec3::new(0.0, 0.0, 1.0), 1e-5));
    }

    #[test]
    fn corner_choice_is_judged_where_the_object_really_is() {
        // A cube moved 10 to the right spans x = 9.5 to 10.5. Clicking at
        // x = 9.7 is nearest the left-hand corners. (Comparing the click with
        // the mesh's un-moved corners at x = -0.5 and 0.5 would wrongly pick
        // the right-hand ones.)
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            at(10.0, 0.0, 0.0),
        );
        let p = pick(&scene, &from_front(9.7, 0.4), PickMode::Vertex).unwrap();
        let Some(ElementKind::Vertex(v)) = p.element else {
            panic!()
        };
        let corner = scene.get(id).unwrap().mesh.as_ref().unwrap().positions[v as usize];
        assert!(corner.x < 0.0 && corner.y > 0.0, "{corner:?}");
    }

    // ---- selecting through the history ------------------------------------

    #[test]
    fn clicking_an_object_selects_it_and_undo_redo_restore_it() {
        let (mut scene, mut history, id) = unit_cube_scene();
        select_at(
            &mut scene,
            &mut history,
            &from_front(0.0, 0.0),
            PickMode::Object,
            SelectOp::Replace,
        )
        .unwrap();
        assert!(scene.selection().contains_node(id));
        assert_eq!(scene.selection().active(), Some(id));

        history.undo(&mut scene).unwrap();
        assert!(scene.selection().is_empty());
        history.redo(&mut scene).unwrap();
        assert!(scene.selection().contains_node(id));
    }

    #[test]
    fn clicking_empty_space_clears_the_selection_but_only_when_replacing() {
        let (mut scene, mut history, id) = unit_cube_scene();
        let miss = from_front(5.0, 5.0);
        select_at(
            &mut scene,
            &mut history,
            &from_front(0.0, 0.0),
            PickMode::Object,
            SelectOp::Replace,
        )
        .unwrap();
        select_at(
            &mut scene,
            &mut history,
            &miss,
            PickMode::Object,
            SelectOp::Add,
        )
        .unwrap();
        assert!(
            scene.selection().contains_node(id),
            "add on empty space changes nothing"
        );
        select_at(
            &mut scene,
            &mut history,
            &miss,
            PickMode::Object,
            SelectOp::Replace,
        )
        .unwrap();
        assert!(scene.selection().is_empty());
        history.undo(&mut scene).unwrap();
        assert!(scene.selection().contains_node(id), "the clear is undoable");
    }

    #[test]
    fn a_click_that_changes_nothing_adds_no_history_entry() {
        let mut scene = Scene::new();
        let mut history = History::new();
        // Clearing an already-empty selection is not a change.
        select_at(
            &mut scene,
            &mut history,
            &from_front(5.0, 5.0),
            PickMode::Object,
            SelectOp::Replace,
        )
        .unwrap();
        assert!(!history.can_undo());
    }

    #[test]
    fn toggling_twice_returns_to_nothing_selected() {
        let (mut scene, mut history, id) = unit_cube_scene();
        let ray = from_front(0.0, 0.0);
        select_at(
            &mut scene,
            &mut history,
            &ray,
            PickMode::Object,
            SelectOp::Toggle,
        )
        .unwrap();
        assert!(scene.selection().contains_node(id));
        select_at(
            &mut scene,
            &mut history,
            &ray,
            PickMode::Object,
            SelectOp::Toggle,
        )
        .unwrap();
        assert!(scene.selection().is_empty());
    }

    #[test]
    fn shift_clicking_builds_up_a_multiple_selection() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let a = add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            at(-2.0, 0.0, 0.0),
        );
        let b = add(
            &mut scene,
            &mut history,
            primitives::cuboid(Vec3::ONE),
            at(2.0, 0.0, 0.0),
        );
        select_at(
            &mut scene,
            &mut history,
            &from_front(-2.0, 0.0),
            PickMode::Object,
            SelectOp::Replace,
        )
        .unwrap();
        select_at(
            &mut scene,
            &mut history,
            &from_front(2.0, 0.0),
            PickMode::Object,
            SelectOp::Add,
        )
        .unwrap();
        let chosen: Vec<_> = scene.selected_nodes().map(|n| n.id).collect();
        assert_eq!(chosen, vec![a, b]);
        assert_eq!(scene.selection().active(), Some(b));
    }

    #[test]
    fn choosing_a_face_selects_the_object_and_that_face() {
        let (mut scene, mut history, id) = unit_cube_scene();
        let p = select_at(
            &mut scene,
            &mut history,
            &from_front(0.0, 0.0),
            PickMode::Face,
            SelectOp::Replace,
        )
        .unwrap()
        .unwrap();
        let Some(ElementKind::Face(f)) = p.element else {
            panic!()
        };
        assert!(scene.selection().contains_node(id));
        assert!(scene.selection().contains_element(Element {
            node: id,
            kind: ElementKind::Face(f)
        }));
        history.undo(&mut scene).unwrap();
        assert!(scene.selection().is_empty());
    }

    #[test]
    fn deleting_a_selected_object_and_undoing_brings_the_selection_back() {
        let (mut scene, mut history, id) = unit_cube_scene();
        select_at(
            &mut scene,
            &mut history,
            &from_front(0.0, 0.0),
            PickMode::Object,
            SelectOp::Replace,
        )
        .unwrap();
        let node = scene.get(id).unwrap().clone();
        history
            .execute(&mut scene, Command::RemoveNode(node))
            .unwrap();
        // The object is gone, so nothing counts as selected...
        assert_eq!(scene.selected_nodes().count(), 0);
        // ...and undoing the delete restores both the object and its selection.
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.selected_nodes().count(), 1);
    }
}
