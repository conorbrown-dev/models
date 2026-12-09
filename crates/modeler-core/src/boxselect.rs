//! Box select: drag a rectangle on the screen and select everything inside.
//!
//! The rectangle is given in screen coordinates where `(-1, -1)` is the
//! bottom left corner and `(1, 1)` the top right, the same convention the
//! picking code uses.
//!
//! What counts as "inside" depends on what you are selecting:
//!
//! - **Points**: the point's position on screen is inside the box.
//! - **Edges**: any part of the edge, as drawn on screen, passes through the
//!   box. (Edges with an end behind the camera are skipped.)
//! - **Faces**: the face's centre is inside the box, as in Blender.
//! - **Objects**: at least one of the object's points is inside the box.
//!   An object much bigger than the box, with no point inside it, is not
//!   picked.
//!
//! By default only things you can actually see are selected: a point on the
//! back of a cube is behind the front faces and is skipped. This is checked
//! by shooting a ray from the camera through the thing and seeing whether
//! anything else is in the way. [`Visibility::XRay`] skips that check and
//! selects hidden things too.

use crate::history::History;
use crate::math::{Mat4, Vec3};
use crate::mesh::Mesh;
use crate::picking::{pick_node, PickMode, Ray};
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::{Element, ElementKind, SelectOp};
use std::collections::BTreeSet;

/// A screen rectangle. Build it from any two opposite corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl ScreenRect {
    pub fn from_corners(ax: f32, ay: f32, bx: f32, by: f32) -> ScreenRect {
        ScreenRect {
            min_x: ax.min(bx),
            min_y: ay.min(by),
            max_x: ax.max(bx),
            max_y: ay.max(by),
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    /// The stretch of the segment `a` to `b` that lies inside the rectangle,
    /// as two fractions of the way along it, or `None` if it misses.
    fn clip_segment(&self, a: (f32, f32), b: (f32, f32)) -> Option<(f32, f32)> {
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        let d = (b.0 - a.0, b.1 - a.1);
        let sides = [
            (-d.0, a.0 - self.min_x),
            (d.0, self.max_x - a.0),
            (-d.1, a.1 - self.min_y),
            (d.1, self.max_y - a.1),
        ];
        for (p, q) in sides {
            if p == 0.0 {
                if q < 0.0 {
                    return None;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    if r > t1 {
                        return None;
                    }
                    t0 = t0.max(r);
                } else {
                    if r < t0 {
                        return None;
                    }
                    t1 = t1.min(r);
                }
            }
        }
        Some((t0, t1))
    }
}

/// Whether hidden things can be selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Only things with a clear line of sight to the camera.
    VisibleOnly,
    /// Everything inside the box, even behind other objects.
    XRay,
}

/// One thing found inside the box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BoxHit {
    pub node: NodeId,
    /// `None` when selecting whole objects.
    pub element: Option<ElementKind>,
}

/// Where a world-space point lands on screen, if it is in front of the
/// camera and between the near and far planes.
fn on_screen(view_proj: &Mat4, p: Vec3) -> Option<Vec3> {
    let s = view_proj.project_point(p)?;
    (0.0..=1.0).contains(&s.z).then_some(s)
}

/// Is there a clear line of sight from the camera to this world-space point?
fn is_visible(scene: &Scene, view_proj: &Mat4, p: Vec3) -> bool {
    let Some(s) = on_screen(view_proj, p) else {
        return false;
    };
    let Some(ray) = Ray::from_screen(view_proj, s.x, s.y) else {
        return false;
    };
    let distance = (p - ray.origin).dot(ray.direction);
    match pick_node(scene, &ray) {
        None => true,
        // Allow a little slack: the point sits on its own surface, so the
        // nearest hit can be the point itself.
        Some(hit) => hit.distance >= distance - (2e-3 * distance.abs() + 1e-3),
    }
}

fn world_points(mesh: &Mesh, world: &Mat4) -> Vec<Vec3> {
    mesh.positions
        .iter()
        .map(|&p| world.transform_point(p))
        .collect()
}

/// Everything inside the box, without changing the selection.
pub fn box_pick(
    scene: &Scene,
    view_proj: &Mat4,
    rect: ScreenRect,
    mode: PickMode,
    visibility: Visibility,
) -> Vec<BoxHit> {
    let ok = |p: Vec3| visibility == Visibility::XRay || is_visible(scene, view_proj, p);
    let mut hits = Vec::new();
    for node in scene.nodes() {
        let Some(mesh) = &node.mesh else { continue };
        let Ok(world) = scene.world_matrix(node.id) else {
            continue;
        };
        let points = world_points(mesh, &world);
        let screen: Vec<Option<Vec3>> = points.iter().map(|&p| on_screen(view_proj, p)).collect();
        let inside = |i: usize| screen[i].is_some_and(|s| rect.contains(s.x, s.y));
        let used: BTreeSet<u32> = mesh.faces.iter().flatten().copied().collect();
        let mut push = |element| {
            hits.push(BoxHit {
                node: node.id,
                element,
            })
        };
        match mode {
            PickMode::Object => {
                if used
                    .iter()
                    .any(|&v| inside(v as usize) && ok(points[v as usize]))
                {
                    push(None);
                }
            }
            PickMode::Vertex => {
                for &v in &used {
                    if inside(v as usize) && ok(points[v as usize]) {
                        push(Some(ElementKind::Vertex(v)));
                    }
                }
            }
            PickMode::Edge => {
                let mut edges = BTreeSet::new();
                for c in &mesh.faces {
                    for i in 0..c.len() {
                        let (a, b) = (c[i], c[(i + 1) % c.len()]);
                        edges.insert((a.min(b), a.max(b)));
                    }
                }
                for (a, b) in edges {
                    let (Some(sa), Some(sb)) = (screen[a as usize], screen[b as usize]) else {
                        continue;
                    };
                    let Some((t0, t1)) = rect.clip_segment((sa.x, sa.y), (sb.x, sb.y)) else {
                        continue;
                    };
                    // Judge visibility at the middle of the part in the box.
                    let t = 0.5 * (t0 + t1);
                    let (pa, pb) = (points[a as usize], points[b as usize]);
                    if ok(pa + (pb - pa) * t) {
                        push(Some(ElementKind::Edge(a, b)));
                    }
                }
            }
            PickMode::Face => {
                for (fi, c) in mesh.faces.iter().enumerate() {
                    let mut sum = Vec3::ZERO;
                    for &v in c {
                        sum = sum + points[v as usize];
                    }
                    let centre = sum * (1.0 / c.len() as f32);
                    if on_screen(view_proj, centre).is_some_and(|s| rect.contains(s.x, s.y))
                        && ok(centre)
                    {
                        push(Some(ElementKind::Face(fi as u32)));
                    }
                }
            }
        }
    }
    hits
}

/// Box select through the history. Returns how many things were inside the box.
///
/// - [`SelectOp::Replace`]: the box becomes the selection (an empty box
///   clears it).
/// - [`SelectOp::Add`]: add what is inside the box.
/// - [`SelectOp::Remove`]: deselect what is inside the box.
/// - [`SelectOp::Toggle`]: flip each thing inside the box.
///
/// Selecting points, edges or faces also selects the objects they belong to
/// (except when removing). No history entry is made if nothing changes.
pub fn box_select(
    scene: &mut Scene,
    history: &mut History,
    view_proj: &Mat4,
    rect: ScreenRect,
    mode: PickMode,
    op: SelectOp,
    visibility: Visibility,
) -> Result<usize, SceneError> {
    let hits = box_pick(scene, view_proj, rect, mode, visibility);
    let current = scene.selection().clone();
    let mut next = if op == SelectOp::Replace {
        current.cleared()
    } else {
        current.clone()
    };
    let item_op = if op == SelectOp::Replace {
        SelectOp::Add
    } else {
        op
    };
    for hit in &hits {
        match hit.element {
            None => next = next.with_node(hit.node, item_op),
            Some(kind) => {
                if op != SelectOp::Remove {
                    next = next.with_node(hit.node, SelectOp::Add);
                }
                next = next.with_element(
                    Element {
                        node: hit.node,
                        kind,
                    },
                    item_op,
                );
            }
        }
    }
    if next != current {
        history.select(scene, next)?;
    }
    Ok(hits.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Command;
    use crate::math::Transform;
    use crate::primitives::cuboid;
    use crate::scene::Node;

    const WHOLE: ScreenRect = ScreenRect {
        min_x: -1.0,
        min_y: -1.0,
        max_x: 1.0,
        max_y: 1.0,
    };

    /// Camera on the +z axis, looking at the origin.
    fn front_view() -> Mat4 {
        Mat4::perspective(0.8, 1.0, 0.1, 100.0).mul(&Mat4::look_at(
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ))
    }

    fn add(scene: &mut Scene, history: &mut History, at: Vec3, mesh: Mesh) -> NodeId {
        let id = scene.allocate_id();
        history
            .execute(
                scene,
                Command::AddNode(Node {
                    id,
                    name: "n".into(),
                    parent: None,
                    transform: Transform::from_translation(at),
                    mesh: Some(mesh),
                }),
            )
            .unwrap();
        id
    }

    fn cube_scene() -> (Scene, History, NodeId) {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = add(
            &mut scene,
            &mut history,
            Vec3::ZERO,
            cuboid(Vec3::new(2.0, 2.0, 2.0)),
        );
        (scene, history, id)
    }

    fn kinds(hits: &[BoxHit]) -> Vec<ElementKind> {
        hits.iter().filter_map(|h| h.element).collect()
    }

    #[test]
    fn rectangle_from_any_corners() {
        let r = ScreenRect::from_corners(0.5, -0.5, -0.5, 0.5);
        assert_eq!((r.min_x, r.min_y, r.max_x, r.max_y), (-0.5, -0.5, 0.5, 0.5));
        assert!(r.contains(0.0, 0.0) && !r.contains(0.6, 0.0));
    }

    #[test]
    fn segments_are_clipped_to_the_box() {
        let r = ScreenRect::from_corners(-1.0, -1.0, 1.0, 1.0);
        // Crosses straight through: both ends outside.
        let (t0, t1) = r.clip_segment((-2.0, 0.0), (2.0, 0.0)).unwrap();
        assert!((t0 - 0.25).abs() < 1e-6 && (t1 - 0.75).abs() < 1e-6);
        assert!(r.clip_segment((-2.0, 2.0), (2.0, 2.0)).is_none());
        // Misses the corner.
        assert!(r.clip_segment((-3.0, 0.0), (0.0, 3.0)).is_none());
    }

    #[test]
    fn only_visible_points_are_selected() {
        let (scene, _, _) = cube_scene();
        let vp = front_view();
        let visible = box_pick(
            &scene,
            &vp,
            WHOLE,
            PickMode::Vertex,
            Visibility::VisibleOnly,
        );
        // The four corners of the face turned toward the camera (z = +1).
        let mut got: Vec<u32> = kinds(&visible)
            .iter()
            .map(|k| match k {
                ElementKind::Vertex(v) => *v,
                _ => unreachable!(),
            })
            .collect();
        got.sort();
        assert_eq!(got, vec![4, 5, 6, 7]);
        let all = box_pick(&scene, &vp, WHOLE, PickMode::Vertex, Visibility::XRay);
        assert_eq!(all.len(), 8);
    }

    #[test]
    fn a_small_box_picks_only_what_is_in_it() {
        let (scene, _, _) = cube_scene();
        let vp = front_view();
        let corner = vp.project_point(Vec3::new(1.0, 1.0, 1.0)).unwrap();
        let r = ScreenRect::from_corners(
            corner.x - 0.02,
            corner.y - 0.02,
            corner.x + 0.02,
            corner.y + 0.02,
        );
        let hits = box_pick(&scene, &vp, r, PickMode::Vertex, Visibility::XRay);
        assert_eq!(kinds(&hits), vec![ElementKind::Vertex(6)]);
    }

    #[test]
    fn faces_by_centre_and_edges_by_any_part() {
        let (scene, _, _) = cube_scene();
        let vp = front_view();
        let faces = box_pick(&scene, &vp, WHOLE, PickMode::Face, Visibility::VisibleOnly);
        assert_eq!(kinds(&faces), vec![ElementKind::Face(1)]); // the front face
        assert_eq!(
            box_pick(&scene, &vp, WHOLE, PickMode::Face, Visibility::XRay).len(),
            6
        );
        let edges = box_pick(&scene, &vp, WHOLE, PickMode::Edge, Visibility::VisibleOnly);
        assert_eq!(edges.len(), 4);
        assert_eq!(
            box_pick(&scene, &vp, WHOLE, PickMode::Edge, Visibility::XRay).len(),
            12
        );
        // A thin box across the middle of the front face's right edge, with
        // neither end of that edge inside it.
        let right = vp.project_point(Vec3::new(1.0, 0.0, 1.0)).unwrap();
        let r = ScreenRect::from_corners(
            right.x - 0.02,
            right.y - 0.02,
            right.x + 0.02,
            right.y + 0.02,
        );
        let hits = box_pick(&scene, &vp, r, PickMode::Edge, Visibility::VisibleOnly);
        assert_eq!(kinds(&hits), vec![ElementKind::Edge(5, 6)]);
    }

    #[test]
    fn a_near_object_hides_a_far_one() {
        let (mut scene, mut history, near) = cube_scene();
        let far = add(
            &mut scene,
            &mut history,
            Vec3::new(0.0, 0.0, -6.0),
            cuboid(Vec3::new(2.0, 2.0, 2.0)),
        );
        let vp = front_view();
        let seen = box_pick(
            &scene,
            &vp,
            WHOLE,
            PickMode::Object,
            Visibility::VisibleOnly,
        );
        assert_eq!(seen.iter().map(|h| h.node).collect::<Vec<_>>(), vec![near]);
        let xray = box_pick(&scene, &vp, WHOLE, PickMode::Object, Visibility::XRay);
        assert!(xray.iter().any(|h| h.node == far) && xray.len() == 2);
    }

    #[test]
    fn nothing_behind_the_camera_is_selected() {
        let mut scene = Scene::new();
        let mut history = History::new();
        add(
            &mut scene,
            &mut history,
            Vec3::new(0.0, 0.0, 20.0),
            cuboid(Vec3::new(2.0, 2.0, 2.0)),
        );
        let vp = front_view();
        for mode in [
            PickMode::Object,
            PickMode::Vertex,
            PickMode::Edge,
            PickMode::Face,
        ] {
            assert!(box_pick(&scene, &vp, WHOLE, mode, Visibility::XRay).is_empty());
        }
    }

    #[test]
    fn moved_objects_are_found_where_they_are() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = add(
            &mut scene,
            &mut history,
            Vec3::new(3.0, 0.0, 0.0),
            cuboid(Vec3::new(1.0, 1.0, 1.0)),
        );
        let vp = front_view();
        let at_origin = ScreenRect::from_corners(-0.2, -0.2, 0.2, 0.2);
        assert!(box_pick(&scene, &vp, at_origin, PickMode::Object, Visibility::XRay).is_empty());
        let c = vp.project_point(Vec3::new(3.0, 0.0, 0.0)).unwrap();
        let r = ScreenRect::from_corners(c.x - 0.3, c.y - 0.3, c.x + 0.3, c.y + 0.3);
        let hits = box_pick(&scene, &vp, r, PickMode::Object, Visibility::XRay);
        assert_eq!(hits.iter().map(|h| h.node).collect::<Vec<_>>(), vec![id]);
    }

    #[test]
    fn operations_and_undo() {
        let (mut scene, mut history, id) = cube_scene();
        let vp = front_view();
        let sel = |scene: &Scene| -> usize { scene.selection().elements().count() };
        let run = |scene: &mut Scene, history: &mut History, rect, op| {
            box_select(
                scene,
                history,
                &vp,
                rect,
                PickMode::Vertex,
                op,
                Visibility::XRay,
            )
            .unwrap()
        };
        // Replace picks all eight points and selects the object.
        assert_eq!(run(&mut scene, &mut history, WHOLE, SelectOp::Replace), 8);
        assert_eq!(sel(&scene), 8);
        assert!(scene.selection().contains_node(id));
        // Remove a small box around one corner.
        let c = vp.project_point(Vec3::new(1.0, 1.0, 1.0)).unwrap();
        let small = ScreenRect::from_corners(c.x - 0.02, c.y - 0.02, c.x + 0.02, c.y + 0.02);
        run(&mut scene, &mut history, small, SelectOp::Remove);
        assert_eq!(sel(&scene), 7);
        // Toggle the same box: it comes back.
        run(&mut scene, &mut history, small, SelectOp::Toggle);
        assert_eq!(sel(&scene), 8);
        // Replace with that small box leaves just one point.
        run(&mut scene, &mut history, small, SelectOp::Replace);
        assert_eq!(sel(&scene), 1);
        // Add the whole thing again.
        run(&mut scene, &mut history, WHOLE, SelectOp::Add);
        assert_eq!(sel(&scene), 8);
        // Replace with an empty region clears everything.
        let empty = ScreenRect::from_corners(0.9, 0.9, 0.95, 0.95);
        run(&mut scene, &mut history, empty, SelectOp::Replace);
        assert!(scene.selection().is_empty());
        // Each change was one undo step; undo walks back.
        history.undo(&mut scene).unwrap();
        assert_eq!(sel(&scene), 8);
    }

    #[test]
    fn no_history_entry_when_nothing_changes() {
        let (mut scene, mut history, _) = cube_scene();
        let vp = front_view();
        let empty = ScreenRect::from_corners(0.9, 0.9, 0.95, 0.95);
        // Selection is already empty, so an empty replace changes nothing.
        box_select(
            &mut scene,
            &mut history,
            &vp,
            empty,
            PickMode::Object,
            SelectOp::Replace,
            Visibility::XRay,
        )
        .unwrap();
        // Only the AddNode is on the undo stack.
        assert!(history.undo(&mut scene).unwrap());
        assert!(!history.can_undo());
    }
}
