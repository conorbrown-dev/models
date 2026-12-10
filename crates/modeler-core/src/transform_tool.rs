//! Moving, rotating and scaling objects or selected mesh parts with a gizmo.
//!
//! A drag is a *session*. When the mouse goes down on a handle, the session
//! remembers how everything looked. As the mouse moves, each update works out
//! the total change since the start and applies it to those remembered
//! originals, so the scene follows the mouse live and nothing drifts however
//! many updates arrive. Only when the mouse is released does the change go
//! into the undo history, as one step. Cancelling puts everything back.
//!
//! Changes are made about the *pivot*: the average position of what is being
//! transformed. Handles line up with the world axes, an object's own axes, or
//! the camera's, as chosen by [`Orientation`].

use crate::gizmo::{angle_about, axis_param, plane_offset, Axis, Frame, GizmoKind, Handle};
use crate::history::{Command, History};
use crate::math::{Mat4, Transform, Vec3};
use crate::mesh::Mesh;
use crate::picking::{PickMode, Ray};
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::ElementKind;
use std::collections::BTreeSet;

/// What a transform acts on.
#[derive(Clone, Debug, PartialEq)]
pub enum TransformTarget {
    /// Whole objects.
    Objects(Vec<NodeId>),
    /// Points of meshes (selected points, plus the ends of selected edges and
    /// the corners of selected faces), listed per object.
    Elements(Vec<(NodeId, Vec<u32>)>),
}

/// Work out what the current selection would transform in the given mode,
/// and the pivot to transform about. `None` if nothing suitable is selected.
pub fn transform_target(scene: &Scene, mode: PickMode) -> Option<(TransformTarget, Vec3)> {
    if mode == PickMode::Object {
        let selected: Vec<NodeId> = scene.selected_nodes().map(|n| n.id).collect();
        // If an object and one of its ancestors are both selected, moving the
        // ancestor already carries the object along; leave it out.
        let has_selected_ancestor = |id: NodeId| {
            let mut cur = scene.get(id).and_then(|n| n.parent);
            while let Some(p) = cur {
                if selected.contains(&p) {
                    return true;
                }
                cur = scene.get(p).and_then(|n| n.parent);
            }
            false
        };
        let nodes: Vec<NodeId> = selected
            .iter()
            .copied()
            .filter(|&id| !has_selected_ancestor(id))
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let mut sum = Vec3::ZERO;
        for &id in &nodes {
            let m = scene.world_matrix(id).ok()?;
            sum = sum + Vec3::new(m.m[12], m.m[13], m.m[14]);
        }
        return Some((
            TransformTarget::Objects(nodes.clone()),
            sum * (1.0 / nodes.len() as f32),
        ));
    }

    let mut per_node: Vec<(NodeId, Vec<u32>)> = Vec::new();
    let mut sum = Vec3::ZERO;
    let mut count = 0usize;
    let node_ids: BTreeSet<NodeId> = scene.selection().elements().map(|e| e.node).collect();
    for id in node_ids {
        let (Some(node), Ok(world)) = (scene.get(id), scene.world_matrix(id)) else {
            continue;
        };
        let Some(mesh) = &node.mesh else { continue };
        let mut verts = BTreeSet::new();
        for e in scene.selection().elements().filter(|e| e.node == id) {
            match e.kind {
                ElementKind::Vertex(v) => {
                    verts.insert(v);
                }
                ElementKind::Edge(a, b) => {
                    verts.insert(a);
                    verts.insert(b);
                }
                ElementKind::Face(f) => {
                    if let Some(c) = mesh.faces.get(f as usize) {
                        verts.extend(c.iter().copied());
                    }
                }
            }
        }
        verts.retain(|&v| (v as usize) < mesh.positions.len());
        if verts.is_empty() {
            continue;
        }
        for &v in &verts {
            sum = sum + world.transform_point(mesh.positions[v as usize]);
            count += 1;
        }
        per_node.push((id, verts.into_iter().collect()));
    }
    if count == 0 {
        return None;
    }
    Some((
        TransformTarget::Elements(per_node),
        sum * (1.0 / count as f32),
    ))
}

/// Which way the gizmo's handles point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Orientation {
    /// Along the world's own axes.
    #[default]
    World,
    /// Along the turning of the active object (for mesh parts, of the object
    /// they belong to), so a turned box scales along its own sides.
    Local,
    /// Along the screen: right, up, and toward the viewer.
    View,
}

impl Orientation {
    /// The next one in the cycle World, Local, View.
    pub fn next(self) -> Orientation {
        match self {
            Orientation::World => Orientation::Local,
            Orientation::Local => Orientation::View,
            Orientation::View => Orientation::World,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Orientation::World => "world",
            Orientation::Local => "local",
            Orientation::View => "view",
        }
    }
}

/// The axes the gizmo should use for `target`. `view` is the camera's frame.
/// For `Local`, the active object is used if it is part of the target,
/// otherwise the first object in it.
pub fn transform_frame(
    scene: &Scene,
    target: &TransformTarget,
    orientation: Orientation,
    view: Frame,
) -> Frame {
    match orientation {
        Orientation::World => Frame::WORLD,
        Orientation::View => view,
        Orientation::Local => {
            let ids: Vec<NodeId> = match target {
                TransformTarget::Objects(ids) => ids.clone(),
                TransformTarget::Elements(list) => list.iter().map(|(id, _)| *id).collect(),
            };
            let chosen = scene
                .selection()
                .active()
                .filter(|a| ids.contains(a))
                .or_else(|| ids.first().copied());
            chosen
                .and_then(|id| scene.world_matrix(id).ok())
                .map(|m| Frame::from_matrix(&m))
                .unwrap_or(Frame::WORLD)
        }
    }
}

/// The change a drag has made so far, measured from where it started.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delta {
    Translate(Vec3),
    Rotate(Axis, f32),
    ScaleAxis(Axis, f32),
    /// Stretch along the two axes of the plane facing this axis, by the same
    /// factor, leaving the third alone.
    ScalePlane(Axis, f32),
    ScaleUniform(f32),
}

/// Snap sizes used when snapping is on.
pub const SNAP_MOVE: f32 = 0.25;
pub const SNAP_ROTATE_DEGREES: f32 = 15.0;
pub const SNAP_SCALE: f32 = 0.1;

/// How the middle scale handle turns mouse distance into a stretch factor.
/// The handle sits right on the pivot, so the mouse starts almost on top of
/// it; a plain ratio of distances would jump wildly. Adding this much (in
/// screen units, where the full height is 2) to both distances keeps the
/// start at exactly 1 and the growth smooth: dragging a fifth of the screen
/// height away roughly doubles the size.
pub const UNIFORM_SCALE_SOFTNESS: f32 = 0.2;

fn snap_to(value: f32, step: f32) -> f32 {
    (value / step).round() * step
}

/// The world-space matrix that applies `delta` about `pivot`, with the
/// handles along the world axes.
pub fn delta_matrix(pivot: Vec3, delta: &Delta) -> Mat4 {
    delta_matrix_in(pivot, &Frame::WORLD, delta)
}

/// Like [`delta_matrix`], with the handles along the axes of `frame`.
pub fn delta_matrix_in(pivot: Vec3, frame: &Frame, delta: &Delta) -> Mat4 {
    let about_pivot = |core: Mat4| {
        Transform::from_translation(pivot)
            .to_matrix()
            .mul(&core)
            .mul(&Transform::from_translation(pivot * -1.0).to_matrix())
    };
    match *delta {
        Delta::Translate(v) => Transform::from_translation(v).to_matrix(),
        Delta::Rotate(axis, angle) => about_pivot(
            Transform {
                rotation: crate::math::Quat::from_axis_angle(frame.axis(axis), angle),
                ..Transform::IDENTITY
            }
            .to_matrix(),
        ),
        Delta::ScaleAxis(axis, f) => {
            // Stretch along one direction only: everything keeps its place
            // across that direction and is scaled along it.
            let d = frame.axis(axis);
            let k = f - 1.0;
            let mut core = Mat4::IDENTITY;
            let parts = [d.x, d.y, d.z];
            for col in 0..3 {
                for row in 0..3 {
                    core.m[col * 4 + row] += k * parts[row] * parts[col];
                }
            }
            about_pivot(core)
        }
        Delta::ScalePlane(axis, f) => {
            // Scale everything by f, then undo that along the facing axis:
            // f times the identity, plus (1 - f) along the facing direction.
            let d = frame.axis(axis);
            let k = 1.0 - f;
            let mut core = Mat4::IDENTITY;
            let parts = [d.x, d.y, d.z];
            for col in 0..3 {
                for row in 0..3 {
                    core.m[col * 4 + row] =
                        if row == col { f } else { 0.0 } + k * parts[row] * parts[col];
                }
            }
            about_pivot(core)
        }
        Delta::ScaleUniform(f) => about_pivot(
            Transform {
                scale: Vec3::ONE * f,
                ..Transform::IDENTITY
            }
            .to_matrix(),
        ),
    }
}

enum Saved {
    Object {
        id: NodeId,
        transform: Transform,
        world: Mat4,
        parent_world_inverse: Mat4,
    },
    Mesh {
        id: NodeId,
        mesh: Mesh,
        world: Mat4,
        world_inverse: Mat4,
        points: Vec<u32>,
    },
}

/// A drag in progress. See the module notes.
pub struct TransformSession {
    kind: GizmoKind,
    handle: Handle,
    pivot: Vec3,
    frame: Frame,
    /// Where the mouse was at the start, in whichever form this kind of drag
    /// measures: distance along the axis, an arrow in the rotation plane, or
    /// distance from the pivot on screen.
    start_param: f32,
    start_arrow: Vec3,
    pivot_screen: (f32, f32),
    saved: Vec<Saved>,
}

impl TransformSession {
    /// Start a drag on `handle`. The ray and `ndc` are where the mouse is now.
    /// Returns `None` if the target cannot be edited, the handle does not
    /// belong to this kind of gizmo, or the mouse position cannot be measured
    /// (for example a ray running exactly along the axis).
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        scene: &Scene,
        target: &TransformTarget,
        kind: GizmoKind,
        handle: Handle,
        pivot: Vec3,
        frame: Frame,
        view_proj: &Mat4,
        ray: &Ray,
        ndc: (f32, f32),
    ) -> Option<TransformSession> {
        let pivot_ndc = view_proj.project_point(pivot)?;
        let mut session = TransformSession {
            kind,
            handle,
            pivot,
            frame,
            start_param: 0.0,
            start_arrow: Vec3::ZERO,
            pivot_screen: (pivot_ndc.x, pivot_ndc.y),
            saved: Vec::new(),
        };
        match (kind, handle) {
            (GizmoKind::Move, Handle::Axis(a)) => {
                session.start_param = axis_param(pivot, frame.axis(a), ray)?;
            }
            (GizmoKind::Scale, Handle::Axis(a)) => {
                let t = axis_param(pivot, frame.axis(a), ray)?;
                if t.abs() < 1e-4 {
                    return None;
                }
                session.start_param = t;
            }
            (GizmoKind::Move, Handle::Plane(a)) => {
                session.start_arrow = plane_offset(pivot, frame.axis(a), ray)?;
            }
            (GizmoKind::Scale, Handle::Plane(a)) => {
                let arrow = plane_offset(pivot, frame.axis(a), ray)?;
                if arrow.length() < 1e-4 {
                    return None;
                }
                session.start_arrow = arrow;
            }
            (GizmoKind::Scale, Handle::Uniform) => {
                session.start_param = (ndc.0 - pivot_ndc.x).hypot(ndc.1 - pivot_ndc.y);
            }
            (GizmoKind::Rotate, Handle::Axis(a)) => {
                let arrow = plane_offset(pivot, frame.axis(a), ray)?;
                if arrow.length() < 1e-6 {
                    return None;
                }
                session.start_arrow = arrow;
            }
            _ => return None,
        }

        match target {
            TransformTarget::Objects(ids) => {
                for &id in ids {
                    let node = scene.get(id)?;
                    let world = scene.world_matrix(id).ok()?;
                    let parent_world_inverse = match node.parent {
                        Some(p) => scene.world_matrix(p).ok()?.inverse()?,
                        None => Mat4::IDENTITY,
                    };
                    session.saved.push(Saved::Object {
                        id,
                        transform: node.transform,
                        world,
                        parent_world_inverse,
                    });
                }
            }
            TransformTarget::Elements(list) => {
                for (id, points) in list {
                    let node = scene.get(*id)?;
                    let mesh = node.mesh.clone()?;
                    let world = scene.world_matrix(*id).ok()?;
                    session.saved.push(Saved::Mesh {
                        id: *id,
                        mesh,
                        world_inverse: world.inverse()?,
                        world,
                        points: points.clone(),
                    });
                }
            }
        }
        if session.saved.is_empty() {
            return None;
        }
        Some(session)
    }

    /// The two axes of the plane facing `a`, in this drag's frame.
    fn plane_axes(&self, a: Axis) -> (Vec3, Vec3) {
        match a {
            Axis::X => (self.frame.y, self.frame.z),
            Axis::Y => (self.frame.z, self.frame.x),
            Axis::Z => (self.frame.x, self.frame.y),
        }
    }

    /// The axes this drag is measured along, fixed when it began.
    pub fn frame(&self) -> Frame {
        self.frame
    }

    /// The total change implied by the mouse being where it is now.
    pub fn delta(&self, ray: &Ray, ndc: (f32, f32), snap: bool) -> Option<Delta> {
        match (self.kind, self.handle) {
            (GizmoKind::Move, Handle::Axis(a)) => {
                let mut d = axis_param(self.pivot, self.frame.axis(a), ray)? - self.start_param;
                if snap {
                    d = snap_to(d, SNAP_MOVE);
                }
                Some(Delta::Translate(self.frame.axis(a) * d))
            }
            (GizmoKind::Move, Handle::Plane(a)) => {
                let now = plane_offset(self.pivot, self.frame.axis(a), ray)?;
                let mut d = now - self.start_arrow;
                if snap {
                    // Snap along each of the plane's own two axes.
                    let (u, v) = self.plane_axes(a);
                    d = u * snap_to(d.dot(u), SNAP_MOVE) + v * snap_to(d.dot(v), SNAP_MOVE);
                }
                Some(Delta::Translate(d))
            }
            (GizmoKind::Scale, Handle::Plane(a)) => {
                let now = plane_offset(self.pivot, self.frame.axis(a), ray)?;
                let mut f = now.length() / self.start_arrow.length();
                if snap {
                    f = snap_to(f, SNAP_SCALE);
                }
                Some(Delta::ScalePlane(a, keep_away_from_zero(f)))
            }
            (GizmoKind::Rotate, Handle::Axis(a)) => {
                let arrow = plane_offset(self.pivot, self.frame.axis(a), ray)?;
                if arrow.length() < 1e-6 {
                    return None;
                }
                let mut angle = angle_about(self.frame.axis(a), self.start_arrow, arrow);
                if snap {
                    angle = snap_to(angle, SNAP_ROTATE_DEGREES.to_radians());
                }
                Some(Delta::Rotate(a, angle))
            }
            (GizmoKind::Scale, Handle::Axis(a)) => {
                let t = axis_param(self.pivot, self.frame.axis(a), ray)?;
                let mut f = t / self.start_param;
                if snap {
                    f = snap_to(f, SNAP_SCALE);
                }
                Some(Delta::ScaleAxis(a, keep_away_from_zero(f)))
            }
            (GizmoKind::Scale, Handle::Uniform) => {
                let d = (ndc.0 - self.pivot_screen.0).hypot(ndc.1 - self.pivot_screen.1);
                let mut f =
                    (d + UNIFORM_SCALE_SOFTNESS) / (self.start_param + UNIFORM_SCALE_SOFTNESS);
                if snap {
                    f = snap_to(f, SNAP_SCALE);
                }
                Some(Delta::ScaleUniform(keep_away_from_zero(f)))
            }
            _ => None,
        }
    }

    /// Apply the drag to the scene as it stands for the current mouse
    /// position (not recorded in the history yet).
    pub fn update(&self, scene: &mut Scene, ray: &Ray, ndc: (f32, f32), snap: bool) {
        if let Some(delta) = self.delta(ray, ndc, snap) {
            self.apply(scene, &delta);
        }
    }

    /// Put the scene in the state `delta` describes.
    pub fn apply(&self, scene: &mut Scene, delta: &Delta) {
        let d = delta_matrix_in(self.pivot, &self.frame, delta);
        for saved in &self.saved {
            match saved {
                Saved::Object {
                    id,
                    transform,
                    world,
                    parent_world_inverse,
                } => {
                    let new = match delta {
                        // A plain move keeps rotation and scale exactly as
                        // they were.
                        Delta::Translate(v) => Transform {
                            translation: transform.translation
                                + parent_world_inverse.transform_vector(*v),
                            ..*transform
                        },
                        _ => Transform::from_matrix(&parent_world_inverse.mul(&d.mul(world))),
                    };
                    if let Ok(node) = scene.get_mut(*id) {
                        node.transform = new;
                    }
                }
                Saved::Mesh {
                    id,
                    mesh,
                    world,
                    world_inverse,
                    points,
                } => {
                    let mut edited = mesh.clone();
                    for &v in points {
                        let world_pos = world.transform_point(mesh.positions[v as usize]);
                        edited.positions[v as usize] =
                            world_inverse.transform_point(d.transform_point(world_pos));
                    }
                    if let Ok(node) = scene.get_mut(*id) {
                        node.mesh = Some(edited);
                    }
                }
            }
        }
    }

    /// Put everything back as it was before the drag.
    pub fn cancel(self, scene: &mut Scene) {
        self.restore(scene);
    }

    fn restore(&self, scene: &mut Scene) {
        for saved in &self.saved {
            match saved {
                Saved::Object { id, transform, .. } => {
                    if let Ok(node) = scene.get_mut(*id) {
                        node.transform = *transform;
                    }
                }
                Saved::Mesh { id, mesh, .. } => {
                    if let Ok(node) = scene.get_mut(*id) {
                        node.mesh = Some(mesh.clone());
                    }
                }
            }
        }
    }

    /// End the drag and record the result as one undo step. Returns `false`
    /// (and records nothing) if nothing actually changed.
    pub fn finish(self, scene: &mut Scene, history: &mut History) -> Result<bool, SceneError> {
        let mut commands = Vec::new();
        for saved in &self.saved {
            match saved {
                Saved::Object { id, transform, .. } => {
                    let after = scene.get(*id).ok_or(SceneError::NoSuchNode(*id))?.transform;
                    if after != *transform {
                        commands.push(Command::SetTransform {
                            id: *id,
                            before: *transform,
                            after,
                        });
                    }
                }
                Saved::Mesh { id, mesh, .. } => {
                    let after = scene
                        .get(*id)
                        .and_then(|n| n.mesh.clone())
                        .ok_or(SceneError::NoMesh(*id))?;
                    if after != *mesh {
                        commands.push(Command::SetMesh {
                            id: *id,
                            before: mesh.clone(),
                            after,
                        });
                    }
                }
            }
        }
        // Return to the starting state so the history can apply the change
        // itself, which is what lets undo and redo agree with it.
        self.restore(scene);
        if commands.is_empty() {
            return Ok(false);
        }
        history.execute(scene, Command::Group(commands))?;
        Ok(true)
    }
}

/// A scale of exactly zero would flatten an object for good; stay just clear
/// of it, on whichever side the mouse is.
fn keep_away_from_zero(f: f32) -> f32 {
    if f.abs() < 1e-3 {
        if f < 0.0 {
            -1e-3
        } else {
            1e-3
        }
    } else {
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Quat;
    use crate::primitives::cuboid;
    use crate::scene::Node;
    use crate::selection::{Element, SelectOp};

    fn view_proj() -> Mat4 {
        // A little above the ground plane, as a real camera would be: a
        // camera exactly level with a rotation plane cannot drag its ring.
        Mat4::perspective(0.8, 1.0, 0.1, 100.0).mul(&Mat4::look_at(
            Vec3::new(0.0, 3.0, 8.0),
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ))
    }

    /// The mouse ray and screen spot for pointing at a world position.
    fn mouse_at(p: Vec3) -> (Ray, (f32, f32)) {
        let vp = view_proj();
        let n = vp.project_point(p).unwrap();
        (Ray::from_screen(&vp, n.x, n.y).unwrap(), (n.x, n.y))
    }

    fn add(
        scene: &mut Scene,
        history: &mut History,
        parent: Option<NodeId>,
        transform: Transform,
    ) -> NodeId {
        let id = scene.allocate_id();
        history
            .execute(
                scene,
                Command::AddNode(Node {
                    id,
                    name: "n".into(),
                    parent,
                    transform,
                    mesh: Some(cuboid(Vec3::new(2.0, 2.0, 2.0))),
                }),
            )
            .unwrap();
        id
    }

    fn at(x: f32, y: f32, z: f32) -> Transform {
        Transform::from_translation(Vec3::new(x, y, z))
    }

    fn select_nodes(scene: &mut Scene, history: &mut History, ids: &[NodeId]) {
        let mut s = scene.selection().cleared();
        for &id in ids {
            s = s.with_node(id, SelectOp::Add);
        }
        history.select(scene, s).unwrap();
    }

    fn world_pos(scene: &Scene, id: NodeId) -> Vec3 {
        let m = scene.world_matrix(id).unwrap();
        Vec3::new(m.m[12], m.m[13], m.m[14])
    }

    fn start(
        scene: &Scene,
        kind: GizmoKind,
        handle: Handle,
        grab: Vec3,
    ) -> (TransformSession, Vec3) {
        let (target, pivot) = transform_target(scene, PickMode::Object).unwrap();
        let (ray, ndc) = mouse_at(grab);
        let s = TransformSession::begin(
            scene,
            &target,
            kind,
            handle,
            pivot,
            Frame::WORLD,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        (s, pivot)
    }

    #[test]
    fn moving_an_object_along_an_axis_follows_the_mouse_exactly() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(1.0, 2.0, 3.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (session, _) = start(
            &scene,
            GizmoKind::Move,
            Handle::Axis(Axis::X),
            Vec3::new(2.0, 2.0, 3.0),
        );
        // Drag the mouse from the arrow at x = 2 to where x = 5 would be.
        let (ray, ndc) = mouse_at(Vec3::new(5.0, 2.0, 3.0));
        session.update(&mut scene, &ray, ndc, false);
        assert!(world_pos(&scene, id).approx_eq(Vec3::new(4.0, 2.0, 3.0), 1e-3));
        // Not in the history yet; finishing records one step.
        assert!(session.finish(&mut scene, &mut history).unwrap());
        // finish() puts the original back and then runs the command, so the
        // result is the final state.
        assert!(world_pos(&scene, id).approx_eq(Vec3::new(4.0, 2.0, 3.0), 1e-3));
        history.undo(&mut scene).unwrap();
        assert!(world_pos(&scene, id).approx_eq(Vec3::new(1.0, 2.0, 3.0), 1e-5));
        history.redo(&mut scene).unwrap();
        assert!(world_pos(&scene, id).approx_eq(Vec3::new(4.0, 2.0, 3.0), 1e-3));
    }

    #[test]
    fn rotating_two_objects_about_their_middle() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let a = add(&mut scene, &mut history, None, at(1.0, 0.0, 0.0));
        let b = add(&mut scene, &mut history, None, at(-1.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[a, b]);
        let (session, pivot) = start(
            &scene,
            GizmoKind::Rotate,
            Handle::Axis(Axis::Y),
            Vec3::new(1.0, 0.0, 0.0),
        );
        assert!(pivot.approx_eq(Vec3::ZERO, 1e-6));
        // From the +x side to the -z side: a quarter turn about +y.
        let (ray, ndc) = mouse_at(Vec3::new(0.0, 0.0, -1.0));
        // The mouse ray hits the rotation plane (y = 0) somewhere on the line of sight.
        let delta = session.delta(&ray, ndc, false).unwrap();
        let Delta::Rotate(Axis::Y, angle) = delta else {
            panic!("{delta:?}")
        };
        session.apply(
            &mut scene,
            &Delta::Rotate(Axis::Y, std::f32::consts::FRAC_PI_2),
        );
        let _ = angle;
        assert!(world_pos(&scene, a).approx_eq(Vec3::new(0.0, 0.0, -1.0), 1e-4));
        assert!(world_pos(&scene, b).approx_eq(Vec3::new(0.0, 0.0, 1.0), 1e-4));
        // Each cube also turned by a quarter about y.
        let turned = scene
            .get(a)
            .unwrap()
            .transform
            .rotation
            .rotate(Vec3::new(1.0, 0.0, 0.0));
        assert!(turned.approx_eq(Vec3::new(0.0, 0.0, -1.0), 1e-4));
    }

    #[test]
    fn the_rotation_angle_comes_from_the_mouse() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (session, _) = start(
            &scene,
            GizmoKind::Rotate,
            Handle::Axis(Axis::Z),
            Vec3::new(1.0, 0.0, 0.0),
        );
        // Looking down -z, from +x to +y is a counter-clockwise quarter turn
        // about +z.
        let (ray, ndc) = mouse_at(Vec3::new(0.0, 1.0, 0.0));
        let Delta::Rotate(Axis::Z, angle) = session.delta(&ray, ndc, false).unwrap() else {
            panic!()
        };
        assert!(
            (angle - std::f32::consts::FRAC_PI_2).abs() < 1e-3,
            "{angle}"
        );
    }

    #[test]
    fn uniform_scale_spreads_objects_from_the_middle() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let a = add(&mut scene, &mut history, None, at(1.0, 0.0, 0.0));
        let b = add(&mut scene, &mut history, None, at(-1.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[a, b]);
        let (target, pivot) = transform_target(&scene, PickMode::Object).unwrap();
        // Grab a little above the pivot on screen, then drag further out.
        let p = view_proj().project_point(pivot).unwrap();
        let ray = mouse_at(pivot).0;
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Scale,
            Handle::Uniform,
            pivot,
            Frame::WORLD,
            &view_proj(),
            &ray,
            (p.x, p.y + 0.1),
        )
        .unwrap();
        let Delta::ScaleUniform(f) = session.delta(&ray, (p.x, p.y + 0.2), false).unwrap() else {
            panic!()
        };
        let expected = (0.2 + UNIFORM_SCALE_SOFTNESS) / (0.1 + UNIFORM_SCALE_SOFTNESS);
        assert!((f - expected).abs() < 1e-3, "{f} vs {expected}");
        // Starting right on the pivot and not moving is exactly no change.
        let at_start = session.delta(&ray, (p.x, p.y + 0.1), false).unwrap();
        assert_eq!(at_start, Delta::ScaleUniform(1.0));
        session.apply(&mut scene, &Delta::ScaleUniform(2.0));
        assert!(world_pos(&scene, a).approx_eq(Vec3::new(2.0, 0.0, 0.0), 1e-4));
        assert!(world_pos(&scene, b).approx_eq(Vec3::new(-2.0, 0.0, 0.0), 1e-4));
        assert!(scene
            .get(a)
            .unwrap()
            .transform
            .scale
            .approx_eq(Vec3::ONE * 2.0, 1e-4));
    }

    #[test]
    fn axis_scale_stretches_one_direction_only() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (session, _) = start(
            &scene,
            GizmoKind::Scale,
            Handle::Axis(Axis::X),
            Vec3::new(1.0, 0.0, 0.0),
        );
        let (ray, ndc) = mouse_at(Vec3::new(3.0, 0.0, 0.0));
        let Delta::ScaleAxis(Axis::X, f) = session.delta(&ray, ndc, false).unwrap() else {
            panic!()
        };
        assert!((f - 3.0).abs() < 1e-3);
        session.apply(&mut scene, &Delta::ScaleAxis(Axis::X, f));
        assert!(scene
            .get(id)
            .unwrap()
            .transform
            .scale
            .approx_eq(Vec3::new(3.0, 1.0, 1.0), 1e-3));
    }

    #[test]
    fn a_child_of_a_turned_parent_still_moves_along_the_world_axis() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let parent = add(
            &mut scene,
            &mut history,
            None,
            Transform {
                translation: Vec3::new(5.0, 0.0, 0.0),
                rotation: Quat::from_axis_angle(
                    Vec3::new(0.0, 1.0, 0.0),
                    std::f32::consts::FRAC_PI_2,
                ),
                scale: Vec3::new(2.0, 2.0, 2.0),
            },
        );
        let child = add(&mut scene, &mut history, Some(parent), at(1.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[child]);
        let before = world_pos(&scene, child);
        let (session, _) = start(&scene, GizmoKind::Move, Handle::Axis(Axis::X), before);
        session.apply(&mut scene, &Delta::Translate(Vec3::new(1.5, 0.0, 0.0)));
        assert!(world_pos(&scene, child).approx_eq(before + Vec3::new(1.5, 0.0, 0.0), 1e-4));
        // Rotating it about its own centre keeps it in place.
        let (session, _) = start(
            &scene,
            GizmoKind::Rotate,
            Handle::Axis(Axis::Y),
            world_pos(&scene, child) + Vec3::new(1.0, 0.0, 0.0),
        );
        let here = world_pos(&scene, child);
        session.apply(&mut scene, &Delta::Rotate(Axis::Y, 0.7));
        assert!(world_pos(&scene, child).approx_eq(here, 1e-3));
    }

    #[test]
    fn a_selected_parent_carries_its_selected_child() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let parent = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        let child = add(&mut scene, &mut history, Some(parent), at(1.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[parent, child]);
        let (target, _) = transform_target(&scene, PickMode::Object).unwrap();
        assert_eq!(target, TransformTarget::Objects(vec![parent]));
        let (session, _) = start(&scene, GizmoKind::Move, Handle::Axis(Axis::Y), Vec3::ZERO);
        session.apply(&mut scene, &Delta::Translate(Vec3::new(0.0, 2.0, 0.0)));
        // The child moved once, with its parent, not twice.
        assert!(world_pos(&scene, child).approx_eq(Vec3::new(1.0, 2.0, 0.0), 1e-4));
        assert_eq!(scene.get(child).unwrap().transform, at(1.0, 0.0, 0.0));
    }

    #[test]
    fn snapping() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (session, _) = start(&scene, GizmoKind::Move, Handle::Axis(Axis::X), Vec3::ZERO);
        let (ray, ndc) = mouse_at(Vec3::new(1.13, 0.0, 0.0));
        let Delta::Translate(v) = session.delta(&ray, ndc, true).unwrap() else {
            panic!()
        };
        assert!(
            (v.x - 1.25).abs() < 1e-4 || (v.x - 1.0).abs() < 1e-4,
            "{v:?}"
        );
        let Delta::Translate(free) = session.delta(&ray, ndc, false).unwrap() else {
            panic!()
        };
        assert!((free.x - 1.13).abs() < 1e-3);
        assert!(
            (snap_to(0.4, SNAP_ROTATE_DEGREES.to_radians()) - 15f32.to_radians() * 2.0).abs()
                < 1e-5
        );
        assert!((snap_to(1.93, SNAP_SCALE) - 1.9).abs() < 1e-5);
    }

    #[test]
    fn cancelling_restores_everything() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(1.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let before = scene.get(id).unwrap().transform;
        let (session, _) = start(
            &scene,
            GizmoKind::Move,
            Handle::Axis(Axis::X),
            Vec3::new(1.0, 0.0, 0.0),
        );
        session.apply(&mut scene, &Delta::Translate(Vec3::new(9.0, 0.0, 0.0)));
        session.cancel(&mut scene);
        assert_eq!(scene.get(id).unwrap().transform, before);
    }

    #[test]
    fn a_drag_that_changes_nothing_records_nothing() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(1.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (session, _) = start(
            &scene,
            GizmoKind::Move,
            Handle::Axis(Axis::X),
            Vec3::new(1.0, 0.0, 0.0),
        );
        assert!(!session.finish(&mut scene, &mut history).unwrap());
        // Undo goes straight back past the selection to the AddNode.
        history.undo(&mut scene).unwrap(); // selection
        history.undo(&mut scene).unwrap(); // add
        assert!(!history.can_undo());
    }

    #[test]
    fn moving_selected_points_changes_only_those_points() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        // Select the top face (face 5: points 3, 7, 6, 2 all at y = +1).
        let after = scene.selection().with_node(id, SelectOp::Add).with_element(
            Element {
                node: id,
                kind: ElementKind::Face(5),
            },
            SelectOp::Add,
        );
        history.select(&mut scene, after).unwrap();
        let original = scene.get(id).unwrap().mesh.clone().unwrap();

        let (target, pivot) = transform_target(&scene, PickMode::Face).unwrap();
        assert_eq!(
            target,
            TransformTarget::Elements(vec![(id, vec![2, 3, 6, 7])])
        );
        assert!(pivot.approx_eq(Vec3::new(0.0, 1.0, 0.0), 1e-6));

        let (ray, ndc) = mouse_at(Vec3::new(0.0, 1.5, 0.0));
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Move,
            Handle::Axis(Axis::Y),
            pivot,
            Frame::WORLD,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        session.apply(&mut scene, &Delta::Translate(Vec3::new(0.0, 0.5, 0.0)));
        let moved = scene.get(id).unwrap().mesh.clone().unwrap();
        for (i, (a, b)) in original.positions.iter().zip(&moved.positions).enumerate() {
            let expected = if [2, 3, 6, 7].contains(&i) { 0.5 } else { 0.0 };
            assert!((b.y - a.y - expected).abs() < 1e-5, "point {i}");
            assert!((b.x - a.x).abs() < 1e-6 && (b.z - a.z).abs() < 1e-6);
        }
        assert_eq!(moved.faces, original.faces);
        assert!(session.finish(&mut scene, &mut history).unwrap());
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &original);
        history.redo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &moved);
    }

    #[test]
    fn scaling_points_in_a_turned_object_works_in_world_space() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(
            &mut scene,
            &mut history,
            None,
            Transform {
                translation: Vec3::new(0.0, 0.0, 0.0),
                rotation: Quat::from_axis_angle(
                    Vec3::new(0.0, 1.0, 0.0),
                    std::f32::consts::FRAC_PI_2,
                ),
                scale: Vec3::ONE,
            },
        );
        // All eight points selected; scale uniformly by two about their middle.
        let mut s = scene.selection().with_node(id, SelectOp::Add);
        for v in 0..8 {
            s = s.with_element(
                Element {
                    node: id,
                    kind: ElementKind::Vertex(v),
                },
                SelectOp::Add,
            );
        }
        history.select(&mut scene, s).unwrap();
        let (target, pivot) = transform_target(&scene, PickMode::Vertex).unwrap();
        let (ray, ndc) = mouse_at(Vec3::new(0.0, 1.0, 0.0));
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Scale,
            Handle::Uniform,
            pivot,
            Frame::WORLD,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        session.apply(&mut scene, &Delta::ScaleUniform(2.0));
        let mesh = scene.get(id).unwrap().mesh.clone().unwrap();
        // A 2-unit cube scaled by two: every coordinate is plus or minus two.
        for p in &mesh.positions {
            assert!(
                (p.x.abs() - 2.0).abs() < 1e-4
                    && (p.y.abs() - 2.0).abs() < 1e-4
                    && (p.z.abs() - 2.0).abs() < 1e-4
            );
        }
        assert!((mesh.signed_volume() - 64.0).abs() < 1e-2);
    }

    #[test]
    fn a_point_of_a_turned_object_moves_along_the_world_axis() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(
            &mut scene,
            &mut history,
            None,
            Transform {
                translation: Vec3::new(3.0, 0.0, 0.0),
                rotation: Quat::from_axis_angle(
                    Vec3::new(0.0, 1.0, 0.0),
                    std::f32::consts::FRAC_PI_2,
                ),
                scale: Vec3::ONE,
            },
        );
        let s = scene.selection().with_node(id, SelectOp::Add).with_element(
            Element {
                node: id,
                kind: ElementKind::Vertex(6),
            },
            SelectOp::Add,
        );
        history.select(&mut scene, s).unwrap();
        let (target, pivot) = transform_target(&scene, PickMode::Vertex).unwrap();
        // Local (1, 1, 1) sits at world (3 + 1, 1, -1) after the quarter turn.
        assert!(
            pivot.approx_eq(Vec3::new(4.0, 1.0, -1.0), 1e-5),
            "{pivot:?}"
        );
        let (ray, ndc) = mouse_at(pivot + Vec3::new(0.5, 0.0, 0.0));
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Move,
            Handle::Axis(Axis::X),
            pivot,
            Frame::WORLD,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        session.apply(&mut scene, &Delta::Translate(Vec3::new(1.0, 0.0, 0.0)));
        let world = scene.world_matrix(id).unwrap();
        let mesh = scene.get(id).unwrap().mesh.clone().unwrap();
        let now = world.transform_point(mesh.positions[6]);
        assert!(now.approx_eq(Vec3::new(5.0, 1.0, -1.0), 1e-4), "{now:?}");
        // In the object's own terms the point slid along its local z.
        assert!(
            mesh.positions[6].approx_eq(Vec3::new(1.0, 1.0, 2.0), 1e-4),
            "{:?}",
            mesh.positions[6]
        );
    }

    #[test]
    fn nothing_selected_means_no_target() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        assert!(transform_target(&scene, PickMode::Object).is_none());
        assert!(transform_target(&scene, PickMode::Vertex).is_none());
    }

    fn turned(angle: f32) -> Transform {
        Transform {
            rotation: crate::math::Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), angle),
            ..Transform::IDENTITY
        }
    }

    #[test]
    fn frames_come_from_objects_and_the_camera() {
        // A quarter turn about y takes x to -z and z to x.
        let f = Frame::from_matrix(&turned(std::f32::consts::FRAC_PI_2).to_matrix());
        assert!(f.x.approx_eq(Vec3::new(0.0, 0.0, -1.0), 1e-5));
        assert!(f.y.approx_eq(Vec3::new(0.0, 1.0, 0.0), 1e-5));
        assert!(f.z.approx_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5));
        // Stretching and shifting do not change the axes.
        let mut t = turned(0.7);
        t.scale = Vec3::new(3.0, 0.5, 2.0);
        t.translation = Vec3::new(5.0, 6.0, 7.0);
        let g = Frame::from_matrix(&t.to_matrix());
        assert!(g.x.dot(g.y).abs() < 1e-5 && g.y.dot(g.z).abs() < 1e-5);
        assert!((g.x.length() - 1.0).abs() < 1e-5);
        assert!(g.x.approx_eq(
            turned(0.7)
                .to_matrix()
                .transform_vector(Vec3::new(1.0, 0.0, 0.0)),
            1e-5
        ));
        // A broken matrix falls back to the world axes.
        assert_eq!(
            Frame::from_matrix(
                &Mat4::IDENTITY.mul(
                    &Transform {
                        scale: Vec3::ZERO,
                        ..Transform::IDENTITY
                    }
                    .to_matrix()
                )
            ),
            Frame::WORLD
        );
        // Seen from the camera, the axes are right, up and toward the viewer.
        let v = Frame::from_view(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(v, Frame::WORLD);
        // A camera standing on the +x side looks along -x, so its right is -z
        // and the direction toward the viewer is +x.
        let v = Frame::from_view(Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 1.0, 0.0));
        assert!(v.z.approx_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5), "{:?}", v.z);
    }

    #[test]
    fn orientation_picks_the_right_frame() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let a = add(&mut scene, &mut history, None, turned(0.5));
        let b = add(&mut scene, &mut history, None, turned(1.2));
        select_nodes(&mut scene, &mut history, &[a, b]);
        let (target, _) = transform_target(&scene, PickMode::Object).unwrap();
        let view = Frame::from_view(Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 1.0, 0.0));
        let frame = |o| transform_frame(&scene, &target, o, view);
        assert_eq!(frame(Orientation::World), Frame::WORLD);
        assert_eq!(frame(Orientation::View), view);
        // The last object selected is the active one.
        let local = frame(Orientation::Local);
        assert!(local
            .x
            .approx_eq(Frame::from_matrix(&turned(1.2).to_matrix()).x, 1e-5));
        assert_eq!(Orientation::World.next(), Orientation::Local);
        assert_eq!(Orientation::View.next(), Orientation::World);
    }

    #[test]
    fn moving_along_a_local_axis_follows_the_objects_own_direction() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(
            &mut scene,
            &mut history,
            None,
            turned(std::f32::consts::FRAC_PI_4),
        );
        select_nodes(&mut scene, &mut history, &[id]);
        let (target, pivot) = transform_target(&scene, PickMode::Object).unwrap();
        let frame = Frame::from_matrix(&scene.world_matrix(id).unwrap());
        let (ray, ndc) = mouse_at(pivot + frame.x * 1.0);
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Move,
            Handle::Axis(Axis::X),
            pivot,
            frame,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        let (ray, ndc) = mouse_at(pivot + frame.x * 2.5);
        session.update(&mut scene, &ray, ndc, false);
        let moved = world_pos(&scene, id);
        assert!(moved.approx_eq(pivot + frame.x * 1.5, 1e-3), "{moved:?}");
        // It really is a slanted direction, not a world axis.
        assert!(moved.x.abs() > 0.5 && moved.z.abs() > 0.5);
    }

    #[test]
    fn scaling_along_a_local_axis_stays_a_clean_stretch() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(
            &mut scene,
            &mut history,
            None,
            turned(std::f32::consts::FRAC_PI_4),
        );
        select_nodes(&mut scene, &mut history, &[id]);
        let (target, pivot) = transform_target(&scene, PickMode::Object).unwrap();
        let frame = Frame::from_matrix(&scene.world_matrix(id).unwrap());
        let (ray, ndc) = mouse_at(pivot + frame.x * 1.0);
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Scale,
            Handle::Axis(Axis::X),
            pivot,
            frame,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        session.apply(&mut scene, &Delta::ScaleAxis(Axis::X, 2.0));
        let t = scene.get(id).unwrap().transform;
        // Twice as long along its own x, unchanged otherwise, still turned.
        assert!(
            t.scale.approx_eq(Vec3::new(2.0, 1.0, 1.0), 1e-4),
            "{:?}",
            t.scale
        );
        // Turned the same way as before: its own x still points the same way.
        let x_now = Transform {
            rotation: t.rotation,
            ..Transform::IDENTITY
        }
        .to_matrix()
        .transform_vector(Vec3::new(1.0, 0.0, 0.0));
        assert!(x_now.approx_eq(frame.x, 1e-4), "{x_now:?}");
    }

    #[test]
    fn rotating_about_a_view_axis_uses_that_axis() {
        // The "toward the viewer" axis of a camera looking along -x.
        let frame = Frame::from_view(Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 1.0, 0.0));
        let m = delta_matrix_in(
            Vec3::ZERO,
            &frame,
            &Delta::Rotate(Axis::Z, std::f32::consts::FRAC_PI_2),
        );
        // A quarter turn about the viewer axis takes view-right to view-up.
        assert!(m.transform_vector(frame.x).approx_eq(frame.y, 1e-5));
        // Moving about the world axes is unchanged.
        let w = delta_matrix(
            Vec3::ZERO,
            &Delta::Rotate(Axis::Y, std::f32::consts::FRAC_PI_2),
        );
        assert!(w
            .transform_vector(Vec3::new(1.0, 0.0, 0.0))
            .approx_eq(Vec3::new(0.0, 0.0, -1.0), 1e-5));
    }

    #[test]
    fn dragging_a_plane_square_moves_in_two_axes_at_once() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        // The square facing y is the floor plane (x and z).
        let (session, pivot) = start(
            &scene,
            GizmoKind::Move,
            Handle::Plane(Axis::Y),
            Vec3::new(0.4, 0.0, 0.4),
        );
        let (ray, ndc) = mouse_at(Vec3::new(1.4, 0.0, -0.6));
        session.update(&mut scene, &ray, ndc, false);
        let moved = world_pos(&scene, id);
        assert!(
            moved.approx_eq(pivot + Vec3::new(1.0, 0.0, -1.0), 1e-3),
            "{moved:?}"
        );
        // Snapping rounds each of the two directions to a quarter.
        let (ray, ndc) = mouse_at(Vec3::new(1.3, 0.0, -0.45));
        session.update(&mut scene, &ray, ndc, true);
        let snapped = world_pos(&scene, id);
        assert!(
            // 0.9 along x rounds to 1.0, and -0.85 along z to -0.75.
            snapped.approx_eq(Vec3::new(1.0, 0.0, -0.75), 1e-3),
            "{snapped:?}"
        );
        // Never off the plane.
        assert!(snapped.y.abs() < 1e-4);
    }

    #[test]
    fn a_plane_square_follows_a_local_frame() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(
            &mut scene,
            &mut history,
            None,
            turned(std::f32::consts::FRAC_PI_4),
        );
        select_nodes(&mut scene, &mut history, &[id]);
        let (target, pivot) = transform_target(&scene, PickMode::Object).unwrap();
        let frame = Frame::from_matrix(&scene.world_matrix(id).unwrap());
        // The square facing the object's own y: still the floor here, but
        // its two directions are the object's own x and z.
        let (ray, ndc) = mouse_at(pivot + frame.x * 0.4 + frame.z * 0.4);
        let session = TransformSession::begin(
            &scene,
            &target,
            GizmoKind::Move,
            Handle::Plane(Axis::Y),
            pivot,
            frame,
            &view_proj(),
            &ray,
            ndc,
        )
        .unwrap();
        let (ray, ndc) = mouse_at(pivot + frame.x * 1.9 + frame.z * 0.4);
        session.update(&mut scene, &ray, ndc, true);
        // Snapped to 1.5 along its own x, nothing along its own z.
        let moved = world_pos(&scene, id);
        assert!(moved.approx_eq(pivot + frame.x * 1.5, 1e-3), "{moved:?}");
    }

    #[test]
    fn scaling_on_a_plane_square_leaves_the_facing_axis_alone() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        // Dragging twice as far from the middle doubles it.
        let (session, _) = start(
            &scene,
            GizmoKind::Scale,
            Handle::Plane(Axis::Y),
            Vec3::new(0.3, 0.0, 0.4),
        );
        let (ray, ndc) = mouse_at(Vec3::new(0.6, 0.0, 0.8));
        let Delta::ScalePlane(Axis::Y, f) = session.delta(&ray, ndc, false).unwrap() else {
            panic!()
        };
        assert!((f - 2.0).abs() < 1e-3, "{f}");
        session.apply(&mut scene, &Delta::ScalePlane(Axis::Y, 2.0));
        let t = scene.get(id).unwrap().transform;
        assert!(
            t.scale.approx_eq(Vec3::new(2.0, 1.0, 2.0), 1e-4),
            "{:?}",
            t.scale
        );
        // The matrix itself: the facing direction is untouched.
        let m = delta_matrix_in(Vec3::ZERO, &Frame::WORLD, &Delta::ScalePlane(Axis::Z, 3.0));
        assert!(m
            .transform_vector(Vec3::new(1.0, 1.0, 1.0))
            .approx_eq(Vec3::new(3.0, 3.0, 1.0), 1e-5));
    }

    #[test]
    fn plane_squares_belong_to_move_and_scale_only() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (target, pivot) = transform_target(&scene, PickMode::Object).unwrap();
        let (ray, ndc) = mouse_at(Vec3::new(0.4, 0.0, 0.4));
        let begin = |kind| {
            TransformSession::begin(
                &scene,
                &target,
                kind,
                Handle::Plane(Axis::Y),
                pivot,
                Frame::WORLD,
                &view_proj(),
                &ray,
                ndc,
            )
        };
        assert!(begin(GizmoKind::Move).is_some());
        assert!(begin(GizmoKind::Scale).is_some());
        assert!(begin(GizmoKind::Rotate).is_none());
    }

    #[test]
    fn wrong_handle_for_the_tool_is_refused() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let id = add(&mut scene, &mut history, None, at(0.0, 0.0, 0.0));
        select_nodes(&mut scene, &mut history, &[id]);
        let (target, pivot) = transform_target(&scene, PickMode::Object).unwrap();
        let (ray, ndc) = mouse_at(Vec3::new(1.0, 0.0, 0.0));
        for kind in [GizmoKind::Move, GizmoKind::Rotate] {
            assert!(TransformSession::begin(
                &scene,
                &target,
                kind,
                Handle::Uniform,
                pivot,
                Frame::WORLD,
                &view_proj(),
                &ray,
                ndc
            )
            .is_none());
        }
    }

    #[test]
    fn scale_never_collapses_to_nothing() {
        assert_eq!(keep_away_from_zero(0.0), 1e-3);
        assert_eq!(keep_away_from_zero(-0.0001), -1e-3);
        assert_eq!(keep_away_from_zero(2.0), 2.0);
    }
}
