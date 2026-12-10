//! Extrude and bevel as drag tools.
//!
//! The X and B keys extrude or bevel by a typed amount in one go. These tools
//! do the same edits with the mouse instead: a handle sits on the selection,
//! and dragging it sets the amount live. Extrude's handle is an arrow along
//! the direction the faces will be pushed; bevel's points across the screen,
//! and dragging it outward makes the bevel wider.
//!
//! Like a move with the gizmo, a drag is a *session*: it remembers the mesh
//! and selection from before, and each mouse move redoes the edit on that
//! original with the new amount, so the result never drifts. Only on release
//! does the edit go into the undo history, as one step, made by the same
//! functions the keys use. Cancelling puts everything back.

use crate::bevel::{
    bevel_edges_rounded, bevel_faces_rounded, bevel_selected_edges, bevel_selected_faces,
};
use crate::edit::{
    extrude_faces_along_normal, extrude_selected_faces, selection_after_edit, EditError,
};
use crate::gizmo::{axis_param, distance_to_segment};
use crate::history::History;
use crate::math::{Mat4, Vec3};
use crate::mesh::Mesh;
use crate::picking::{PickMode, Ray};
use crate::scene::{NodeId, Scene};
use crate::selection::{ElementKind, Selection};
use crate::vertex_bevel::{bevel_selected_vertices, bevel_vertices_rounded};
use std::collections::BTreeSet;

/// The drag tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeshTool {
    /// Push the selected faces out (or in, dragging back past the start).
    Extrude,
    /// Bevel the selection: corners in point mode, edges in edge mode, and
    /// the rim of each face in face mode.
    Bevel,
}

/// With Ctrl held, drag amounts go in steps of this many units.
pub const SNAP_MESH_TOOL: f32 = 0.05;

/// Drags shorter than this (in the object's own units) count as no edit.
const MIN_AMOUNT: f32 = 1e-4;

/// What the tool works on, read from the selection.
#[derive(Clone, Debug, PartialEq)]
enum Parts {
    Faces(Vec<u32>),
    Edges(Vec<(u32, u32)>),
    Points(Vec<u32>),
}

impl Parts {
    /// The parts of `node` the tool would act on in this pick mode, if any.
    fn read(scene: &Scene, node: NodeId, tool: MeshTool, mode: PickMode) -> Option<Parts> {
        let elements = || scene.selection().elements().filter(move |e| e.node == node);
        let faces: Vec<u32> = elements()
            .filter_map(|e| match e.kind {
                ElementKind::Face(f) => Some(f),
                _ => None,
            })
            .collect();
        let parts = match (tool, mode) {
            (MeshTool::Extrude, _) => Parts::Faces(faces),
            (MeshTool::Bevel, PickMode::Face) => Parts::Faces(faces),
            (MeshTool::Bevel, PickMode::Edge) => Parts::Edges(
                elements()
                    .filter_map(|e| match e.kind {
                        ElementKind::Edge(a, b) => Some((a, b)),
                        _ => None,
                    })
                    .collect(),
            ),
            (MeshTool::Bevel, PickMode::Vertex) => Parts::Points(
                elements()
                    .filter_map(|e| match e.kind {
                        ElementKind::Vertex(v) => Some(v),
                        _ => None,
                    })
                    .collect(),
            ),
            (MeshTool::Bevel, PickMode::Object) => return None,
        };
        let empty = match &parts {
            Parts::Faces(f) => f.is_empty(),
            Parts::Edges(e) => e.is_empty(),
            Parts::Points(p) => p.is_empty(),
        };
        (!empty).then_some(parts)
    }

    /// Every point these parts touch (that exists in the mesh).
    fn points(&self, mesh: &Mesh) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        match self {
            Parts::Faces(faces) => {
                for &f in faces {
                    if let Some(c) = mesh.faces.get(f as usize) {
                        out.extend(c.iter().copied());
                    }
                }
            }
            Parts::Edges(edges) => {
                for &(a, b) in edges {
                    out.insert(a);
                    out.insert(b);
                }
            }
            Parts::Points(points) => out.extend(points.iter().copied()),
        }
        out.retain(|&v| (v as usize) < mesh.positions.len());
        out
    }
}

/// The handle to draw and drag for a tool: a line from `origin` along
/// `direction` (in world space, length 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshToolHandle {
    pub tool: MeshTool,
    pub origin: Vec3,
    pub direction: Vec3,
    /// How many of the object's own units one world unit along `direction`
    /// is worth, so a drag can be turned into an extrude distance or a bevel
    /// width in the units the typed numbers use.
    pub local_per_world: f32,
}

impl MeshToolHandle {
    /// Where the handle is for the active object's selection, or `None` when
    /// the tool has nothing to work on (no faces to extrude; nothing of the
    /// pick mode's kind to bevel, or object mode). `view_right` is the
    /// camera's right, which the bevel handle points along.
    pub fn find(
        scene: &Scene,
        tool: MeshTool,
        mode: PickMode,
        view_right: Vec3,
    ) -> Option<MeshToolHandle> {
        let node = scene.selection().active()?;
        let parts = Parts::read(scene, node, tool, mode)?;
        Self::for_parts(scene, node, tool, &parts, view_right)
    }

    fn for_parts(
        scene: &Scene,
        node: NodeId,
        tool: MeshTool,
        parts: &Parts,
        view_right: Vec3,
    ) -> Option<MeshToolHandle> {
        let mesh = scene.get(node)?.mesh.as_ref()?;
        let world = scene.world_matrix(node).ok()?;
        let points = parts.points(mesh);
        if points.is_empty() {
            return None;
        }
        let origin = points.iter().fold(Vec3::ZERO, |a, &v| {
            a + world.transform_point(mesh.positions[v as usize])
        }) * (1.0 / points.len() as f32);
        let (direction, local_per_world) = match (tool, parts) {
            (MeshTool::Extrude, Parts::Faces(faces)) => {
                let local = newell_direction(mesh, faces)?;
                let moved = world.transform_vector(local);
                let len = moved.length();
                if len.is_nan() || len <= 1e-8 {
                    return None;
                }
                (moved * (1.0 / len), 1.0 / len)
            }
            (MeshTool::Bevel, _) => {
                let d = view_right.normalized();
                if d.length() < 0.5 {
                    return None;
                }
                let inverse: Mat4 = world.inverse()?;
                (d, inverse.transform_vector(d).length())
            }
            _ => return None,
        };
        local_per_world.is_finite().then_some(MeshToolHandle {
            tool,
            origin,
            direction,
            local_per_world,
        })
    }

    /// The lines to draw at `size` world units long, each with its width in
    /// pixels: a thin shaft and a fat tip (an arrow head for extrude, a block
    /// for bevel).
    pub fn lines(&self, size: f32) -> Vec<(Vec3, Vec3, f32)> {
        let (p, d) = (self.origin, self.direction);
        let tip = match self.tool {
            MeshTool::Extrude => 9.0,
            MeshTool::Bevel => 12.0,
        };
        vec![
            (p, p + d * (size * 0.8), 2.5),
            (p + d * (size * 0.8), p + d * size, tip),
        ]
    }

    /// Is the mouse within `tolerance_px` of the handle drawn at `size`?
    /// Positions are pixels of a `viewport`-sized window.
    pub fn hit(
        &self,
        size: f32,
        view_proj: &Mat4,
        viewport: (f32, f32),
        mouse_px: (f32, f32),
        tolerance_px: f32,
    ) -> bool {
        let to_px = |p: Vec3| -> Option<(f32, f32)> {
            let n = view_proj.project_point(p)?;
            if !(0.0..=1.0).contains(&n.z) {
                return None;
            }
            Some((
                (n.x + 1.0) * 0.5 * viewport.0,
                (1.0 - n.y) * 0.5 * viewport.1,
            ))
        };
        let (Some(a), Some(b)) = (
            to_px(self.origin),
            to_px(self.origin + self.direction * size),
        ) else {
            return false;
        };
        distance_to_segment(mouse_px, a, b) <= tolerance_px
    }
}

/// The average outward direction of the faces, larger faces counting for
/// more, in the mesh's own space; the way an extrude pushes them.
fn newell_direction(mesh: &Mesh, faces: &[u32]) -> Option<Vec3> {
    let mut sum = Vec3::ZERO;
    let mut seen = BTreeSet::new();
    for &f in faces.iter().filter(|f| seen.insert(**f)) {
        let c = mesh.faces.get(f as usize)?;
        for i in 0..c.len() {
            let a = mesh.positions[c[i] as usize];
            let b = mesh.positions[c[(i + 1) % c.len()] as usize];
            sum.x += (a.y - b.y) * (a.z + b.z);
            sum.y += (a.z - b.z) * (a.x + b.x);
            sum.z += (a.x - b.x) * (a.y + b.y);
        }
    }
    (sum.length() > 1e-8).then(|| sum.normalized())
}

/// A drag of an extrude or bevel handle in progress. See the module notes.
pub struct MeshToolSession {
    tool: MeshTool,
    node: NodeId,
    parts: Parts,
    segments: u32,
    handle: MeshToolHandle,
    /// Where along the handle's line the mouse was when the drag began.
    start: f32,
    mesh: Mesh,
    selection: Selection,
    /// The amount the scene currently shows, in the object's own units. Zero
    /// means the scene shows the original.
    amount: f32,
}

impl MeshToolSession {
    /// Start a drag where `ray` points. Returns `None` when the tool has
    /// nothing to work on or the mouse cannot be measured along the handle
    /// (the handle pointing straight at the camera). `segments` is the bevel
    /// roundness; extrude ignores it.
    pub fn begin(
        scene: &Scene,
        tool: MeshTool,
        mode: PickMode,
        segments: u32,
        view_right: Vec3,
        ray: &Ray,
    ) -> Option<MeshToolSession> {
        let node = scene.selection().active()?;
        let parts = Parts::read(scene, node, tool, mode)?;
        let handle = MeshToolHandle::for_parts(scene, node, tool, &parts, view_right)?;
        let start = axis_param(handle.origin, handle.direction, ray)?;
        Some(MeshToolSession {
            tool,
            node,
            parts,
            segments,
            handle,
            start,
            mesh: scene.get(node)?.mesh.clone()?,
            selection: scene.selection().clone(),
            amount: 0.0,
        })
    }

    pub fn tool(&self) -> MeshTool {
        self.tool
    }

    /// The handle as it was when the drag began; it stays put while dragging.
    pub fn handle(&self) -> MeshToolHandle {
        self.handle
    }

    /// The extrude distance or bevel width the scene shows now, in the
    /// object's own units. Negative extrudes push inward; a bevel is never
    /// negative.
    pub fn amount(&self) -> f32 {
        self.amount
    }

    /// The amount the mouse asks for, before trying it.
    fn wanted(&self, ray: &Ray, snap: bool) -> Option<f32> {
        let t = axis_param(self.handle.origin, self.handle.direction, ray)?;
        let mut amount = (t - self.start) * self.handle.local_per_world;
        if self.tool == MeshTool::Bevel {
            amount = amount.max(0.0);
        }
        if snap {
            amount = (amount / SNAP_MESH_TOOL).round() * SNAP_MESH_TOOL;
        }
        Some(amount)
    }

    /// The edit made on the original mesh by `amount`, and what it selects.
    fn edit(&self, amount: f32) -> Result<(Mesh, Vec<ElementKind>), EditError> {
        let faces = |f: &[u32]| f.iter().map(|&f| ElementKind::Face(f)).collect::<Vec<_>>();
        Ok(match (&self.tool, &self.parts) {
            (MeshTool::Extrude, Parts::Faces(f)) => (
                extrude_faces_along_normal(&self.mesh, f, amount)?.mesh,
                faces(f),
            ),
            (MeshTool::Bevel, Parts::Faces(f)) => (
                bevel_faces_rounded(&self.mesh, f, amount, self.segments)?.mesh,
                faces(f),
            ),
            (MeshTool::Bevel, Parts::Edges(e)) => {
                let b = bevel_edges_rounded(&self.mesh, e, amount, self.segments)?;
                (b.mesh, faces(&b.strip_faces))
            }
            (MeshTool::Bevel, Parts::Points(p)) => {
                let b = bevel_vertices_rounded(&self.mesh, p, amount, self.segments)?;
                (b.mesh, faces(&b.cap_faces))
            }
            _ => return Err(EditError::NothingSelected),
        })
    }

    /// Show the edit for where the mouse is now (not recorded in the history
    /// yet). An amount the edit cannot make (a bevel wider than the edges
    /// allow) is skipped and the last good one stays. Returns whether the
    /// scene changed.
    pub fn update(&mut self, scene: &mut Scene, ray: &Ray, snap: bool) -> bool {
        let Some(amount) = self.wanted(ray, snap) else {
            return false;
        };
        if amount.abs() < MIN_AMOUNT {
            if self.amount == 0.0 {
                return false;
            }
            self.restore(scene);
            self.amount = 0.0;
            return true;
        }
        if amount == self.amount {
            return false;
        }
        let Ok((mesh, select)) = self.edit(amount) else {
            return false;
        };
        if scene.set_mesh(self.node, mesh).is_err() {
            return false;
        }
        scene.set_selection(selection_after_edit(&self.selection, self.node, &select));
        self.amount = amount;
        true
    }

    fn restore(&self, scene: &mut Scene) {
        let _ = scene.set_mesh(self.node, self.mesh.clone());
        scene.set_selection(self.selection.clone());
    }

    /// Put everything back as it was before the drag.
    pub fn cancel(self, scene: &mut Scene) {
        self.restore(scene);
    }

    /// End the drag and record the edit as one undo step. Returns the amount
    /// used, or zero (and records nothing) when the handle was not pulled.
    pub fn finish(self, scene: &mut Scene, history: &mut History) -> Result<f32, EditError> {
        // Go back to the start so the edit is made, and undone, exactly the
        // way the keys make it.
        self.restore(scene);
        let amount = self.amount;
        if amount == 0.0 {
            return Ok(0.0);
        }
        let (node, segments) = (self.node, self.segments);
        match (self.tool, &self.parts) {
            (MeshTool::Extrude, _) => {
                extrude_selected_faces(scene, history, node, amount).map(|_| ())
            }
            (MeshTool::Bevel, Parts::Faces(_)) => {
                bevel_selected_faces(scene, history, node, amount, segments).map(|_| ())
            }
            (MeshTool::Bevel, Parts::Edges(_)) => {
                bevel_selected_edges(scene, history, node, amount, segments).map(|_| ())
            }
            (MeshTool::Bevel, Parts::Points(_)) => {
                bevel_selected_vertices(scene, history, node, amount, segments).map(|_| ())
            }
        }?;
        Ok(amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Command;
    use crate::math::{Quat, Transform};
    use crate::primitives::cuboid;
    use crate::scene::Node;
    use crate::selection::{Element, SelectOp};

    const RIGHT: Vec3 = Vec3::new(1.0, 0.0, 0.0);

    /// A 2x2x2 cube at `at`, scaled by `scale`, with one element selected.
    fn setup(at: Vec3, scale: f32, kind: ElementKind) -> (Scene, History, NodeId) {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = scene.allocate_id();
        history
            .execute(
                &mut scene,
                Command::AddNode(Node {
                    id,
                    name: "cube".into(),
                    parent: None,
                    transform: Transform {
                        translation: at,
                        rotation: Quat::IDENTITY,
                        scale: Vec3::new(scale, scale, scale),
                    },
                    mesh: Some(cuboid(Vec3::new(2.0, 2.0, 2.0))),
                }),
            )
            .unwrap();
        let sel = scene
            .selection()
            .with_node(id, SelectOp::Replace)
            .with_element(Element { node: id, kind }, SelectOp::Add);
        history.select(&mut scene, sel).unwrap();
        (scene, history, id)
    }

    fn top(scene: &Scene, id: NodeId) -> u32 {
        let m = scene.get(id).unwrap().mesh.as_ref().unwrap();
        (0..m.faces.len())
            .find(|&f| m.face_normal(f).y > 0.99)
            .unwrap() as u32
    }

    fn mesh(scene: &Scene, id: NodeId) -> Mesh {
        scene.get(id).unwrap().mesh.clone().unwrap()
    }

    /// A ray looking along -z that passes through `p`.
    fn ray_through(p: Vec3) -> Ray {
        Ray::new(p + Vec3::new(0.0, 0.0, 10.0), Vec3::new(0.0, 0.0, -1.0))
    }

    fn top_face_scene(at: Vec3, scale: f32) -> (Scene, History, NodeId, u32) {
        let (mut s, mut h, id) = setup(at, scale, ElementKind::Vertex(0));
        let t = top(&s, id);
        let sel = s.selection().with_node(id, SelectOp::Replace).with_element(
            Element {
                node: id,
                kind: ElementKind::Face(t),
            },
            SelectOp::Add,
        );
        h.select(&mut s, sel).unwrap();
        (s, h, id, t)
    }

    #[test]
    fn the_extrude_handle_sits_on_the_faces_and_points_out() {
        let (s, _, _, _) = top_face_scene(Vec3::new(3.0, 0.0, 0.0), 1.0);
        let h = MeshToolHandle::find(&s, MeshTool::Extrude, PickMode::Face, RIGHT).unwrap();
        assert!(h.origin.approx_eq(Vec3::new(3.0, 1.0, 0.0), 1e-5), "{h:?}");
        assert!(h.direction.approx_eq(Vec3::new(0.0, 1.0, 0.0), 1e-5));
        assert!((h.local_per_world - 1.0).abs() < 1e-5);
        // The bevel handle runs along the screen's right instead.
        let b = MeshToolHandle::find(&s, MeshTool::Bevel, PickMode::Face, RIGHT).unwrap();
        assert!(b.direction.approx_eq(RIGHT, 1e-5));
        // In object mode there is nothing to bevel; with no faces, nothing to
        // extrude.
        assert!(MeshToolHandle::find(&s, MeshTool::Bevel, PickMode::Object, RIGHT).is_none());
        let (s, _, _) = setup(Vec3::ZERO, 1.0, ElementKind::edge(0, 1));
        assert!(MeshToolHandle::find(&s, MeshTool::Extrude, PickMode::Edge, RIGHT).is_none());
        assert!(MeshToolHandle::find(&s, MeshTool::Bevel, PickMode::Edge, RIGHT).is_some());
        assert!(MeshToolHandle::find(&s, MeshTool::Bevel, PickMode::Face, RIGHT).is_none());
    }

    #[test]
    fn dragging_extrudes_live_and_finishing_is_one_undo_step() {
        let (mut s, mut h, id, t) = top_face_scene(Vec3::ZERO, 1.0);
        let before = mesh(&s, id);
        let undo_depth_before = h.can_undo();
        let mut session = MeshToolSession::begin(
            &s,
            MeshTool::Extrude,
            PickMode::Face,
            1,
            RIGHT,
            &ray_through(Vec3::new(0.0, 1.2, 0.0)),
        )
        .unwrap();
        // Pull up by 0.7.
        assert!(session.update(&mut s, &ray_through(Vec3::new(0.0, 1.9, 0.0)), false));
        assert!((session.amount() - 0.7).abs() < 1e-4);
        let live = mesh(&s, id);
        assert_eq!(live.faces.len(), 10);
        for &v in &live.faces[t as usize] {
            assert!((live.positions[v as usize].y - 1.7).abs() < 1e-4);
        }
        // Back past the start pushes inward.
        assert!(session.update(&mut s, &ray_through(Vec3::new(0.0, 0.9, 0.0)), false));
        assert!((session.amount() + 0.3).abs() < 1e-4);
        // Nothing went into the history while dragging.
        assert_eq!(h.can_undo(), undo_depth_before);
        session.update(&mut s, &ray_through(Vec3::new(0.0, 2.2, 0.0)), false);
        let shown = mesh(&s, id);
        assert!((session.finish(&mut s, &mut h).unwrap() - 1.0).abs() < 1e-4);
        // The recorded edit is exactly what was shown, the cap still selected.
        assert_eq!(mesh(&s, id), shown);
        let kinds: Vec<ElementKind> = s.selection().elements().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![ElementKind::Face(t)]);
        h.undo(&mut s).unwrap();
        assert_eq!(mesh(&s, id), before);
    }

    #[test]
    fn drag_amounts_are_in_the_objects_own_units_and_snap_with_ctrl() {
        // The cube is drawn twice as big, so 1 world unit is 0.5 of its own.
        let (mut s, _, id, t) = top_face_scene(Vec3::ZERO, 2.0);
        let mut session = MeshToolSession::begin(
            &s,
            MeshTool::Extrude,
            PickMode::Face,
            1,
            RIGHT,
            &ray_through(Vec3::new(0.0, 2.0, 0.0)),
        )
        .unwrap();
        session.update(&mut s, &ray_through(Vec3::new(0.0, 3.0, 0.0)), false);
        assert!((session.amount() - 0.5).abs() < 1e-4);
        let live = mesh(&s, id);
        let v = live.faces[t as usize][0];
        assert!((live.positions[v as usize].y - 1.5).abs() < 1e-4);
        // Snapping rounds to steps.
        session.update(&mut s, &ray_through(Vec3::new(0.0, 2.43, 0.0)), true);
        assert!(
            (session.amount() - 0.2).abs() < 1e-5,
            "{}",
            session.amount()
        );
    }

    #[test]
    fn bevel_drag_widens_and_stops_at_what_the_mesh_allows() {
        let (mut s, mut h, id, t) = top_face_scene(Vec3::ZERO, 1.0);
        let before = mesh(&s, id);
        let start = Vec3::new(0.5, 1.0, 0.0);
        let mut session = MeshToolSession::begin(
            &s,
            MeshTool::Bevel,
            PickMode::Face,
            1,
            RIGHT,
            &ray_through(start),
        )
        .unwrap();
        // Dragging left (inward) is no bevel at all.
        assert!(!session.update(&mut s, &ray_through(start - RIGHT * 0.3), false));
        assert_eq!(session.amount(), 0.0);
        assert_eq!(mesh(&s, id), before);
        assert!(session.update(&mut s, &ray_through(start + RIGHT * 0.25), false));
        assert!((session.amount() - 0.25).abs() < 1e-4);
        let live = mesh(&s, id);
        assert!(live.faces.len() > before.faces.len());
        for &v in &live.faces[t as usize] {
            assert!((live.positions[v as usize].x.abs() - 0.75).abs() < 1e-4);
        }
        // Far too wide: the last width that worked stays.
        assert!(!session.update(&mut s, &ray_through(start + RIGHT * 5.0), false));
        assert!((session.amount() - 0.25).abs() < 1e-4);
        assert_eq!(mesh(&s, id), live);
        assert!((session.finish(&mut s, &mut h).unwrap() - 0.25).abs() < 1e-4);
        assert_eq!(mesh(&s, id), live);
        h.undo(&mut s).unwrap();
        assert_eq!(mesh(&s, id), before);
    }

    #[test]
    fn bevel_drag_on_edges_and_points() {
        for (mode, kind, faces_after) in [
            (PickMode::Edge, ElementKind::edge(0, 1), 7),
            (PickMode::Vertex, ElementKind::Vertex(0), 7),
        ] {
            let (mut s, mut h, id) = setup(Vec3::ZERO, 1.0, kind);
            let h0 = MeshToolHandle::find(&s, MeshTool::Bevel, mode, RIGHT).unwrap();
            let mut session = MeshToolSession::begin(
                &s,
                MeshTool::Bevel,
                mode,
                1,
                RIGHT,
                &ray_through(h0.origin),
            )
            .unwrap();
            session.update(&mut s, &ray_through(h0.origin + RIGHT * 0.3), false);
            assert_eq!(mesh(&s, id).faces.len(), faces_after, "{mode:?}");
            // The new faces are what is selected while dragging, as after.
            assert!(s
                .selection()
                .elements()
                .all(|e| matches!(e.kind, ElementKind::Face(_))));
            session.finish(&mut s, &mut h).unwrap();
            assert_eq!(mesh(&s, id).faces.len(), faces_after);
        }
    }

    #[test]
    fn cancelling_or_not_pulling_changes_nothing() {
        let (mut s, mut h, id, _) = top_face_scene(Vec3::ZERO, 1.0);
        let before = (mesh(&s, id), s.selection().clone());
        let ray = ray_through(Vec3::new(0.0, 1.2, 0.0));
        let mut session =
            MeshToolSession::begin(&s, MeshTool::Extrude, PickMode::Face, 1, RIGHT, &ray).unwrap();
        session.update(&mut s, &ray_through(Vec3::new(0.0, 2.0, 0.0)), false);
        session.cancel(&mut s);
        assert_eq!((mesh(&s, id), s.selection().clone()), before);
        // Pulled and brought back to the start: no edit, nothing recorded.
        let mut session =
            MeshToolSession::begin(&s, MeshTool::Extrude, PickMode::Face, 1, RIGHT, &ray).unwrap();
        session.update(&mut s, &ray_through(Vec3::new(0.0, 2.0, 0.0)), false);
        session.update(&mut s, &ray, false);
        assert_eq!(session.finish(&mut s, &mut h).unwrap(), 0.0);
        assert_eq!((mesh(&s, id), s.selection().clone()), before);
        // The last step in the history is still the face being selected.
        h.undo(&mut s).unwrap();
        assert_eq!(mesh(&s, id), before.0);
        let kinds: Vec<ElementKind> = s.selection().elements().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![ElementKind::Vertex(0)]);
    }
}
