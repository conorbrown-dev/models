//! Mesh editing operations. Each one takes a mesh and returns a new mesh,
//! never changing the original, so callers (and undo) can keep the old one.

use crate::halfedge::{HalfEdgeError, HalfEdgeMesh};
use crate::history::{Command, History};
use crate::math::Vec3;
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::{Element, ElementKind, SelectOp};
use std::collections::{HashMap, HashSet};

/// Why an edit could not be done.
#[derive(Clone, Debug, PartialEq)]
pub enum EditError {
    /// No faces were given.
    NothingSelected,
    /// A face number does not exist in the mesh.
    FaceOutOfRange(u32),
    /// Every face of a closed surface was chosen, so there is no edge where
    /// side walls could be built.
    WholeSurface,
    /// The result would have an edge shared by more than two faces or a point
    /// pinched between separate sheets. This happens when the chosen faces
    /// touch each other only at a corner.
    NonManifoldResult(HalfEdgeError),
    /// The chosen faces point in opposite directions and cancel out, so there
    /// is no single direction to push them in.
    NoDirection,
    /// The input mesh itself is not usable.
    BadMesh(HalfEdgeError),
    /// The object is missing or has no mesh.
    Scene(SceneError),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::NothingSelected => write!(f, "no faces selected"),
            EditError::FaceOutOfRange(i) => write!(f, "face {i} does not exist"),
            EditError::WholeSurface => write!(f, "cannot extrude every face of a closed surface"),
            EditError::NonManifoldResult(e) => {
                write!(f, "the result would be a broken surface: {e}")
            }
            EditError::NoDirection => write!(f, "selected faces have no common direction"),
            EditError::BadMesh(e) => write!(f, "the mesh is not valid for editing: {e}"),
            EditError::Scene(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EditError {}

/// The outcome of an extrusion.
#[derive(Clone, Debug)]
pub struct Extrusion {
    /// The edited mesh. The chosen faces keep their numbers (they are now the
    /// caps); the side walls are added at the end.
    pub mesh: Mesh,
    /// Every point that belongs to the cap, ready to be moved. Includes the
    /// duplicated border points and any interior points of the region.
    pub cap_vertices: Vec<u32>,
    /// Numbers of the new side wall faces.
    pub side_faces: Vec<u32>,
}

/// Pull the chosen faces out of the mesh as one connected region.
///
/// The faces stay where they are for now; a ring of side walls joins them to
/// the surface they came from, with zero height. Move [`Extrusion::cap_vertices`]
/// afterwards to give it height. Where two chosen faces touch, no wall is
/// built between them, so a group of neighbouring faces rises as one lump.
pub fn extrude_faces(mesh: &Mesh, faces: &[u32]) -> Result<Extrusion, EditError> {
    let chosen: Vec<u32> = {
        let mut seen = HashSet::new();
        faces.iter().copied().filter(|f| seen.insert(*f)).collect()
    };
    if chosen.is_empty() {
        return Err(EditError::NothingSelected);
    }
    for &f in &chosen {
        if f as usize >= mesh.faces.len() {
            return Err(EditError::FaceOutOfRange(f));
        }
    }
    HalfEdgeMesh::from_mesh(mesh).map_err(EditError::BadMesh)?;

    // Every one-way edge of every chosen face.
    let mut directed: HashSet<(u32, u32)> = HashSet::new();
    for &f in &chosen {
        let c = &mesh.faces[f as usize];
        for i in 0..c.len() {
            directed.insert((c[i], c[(i + 1) % c.len()]));
        }
    }
    // A border edge is one whose opposite direction is not in a chosen face.
    let mut border: Vec<(u32, u32)> = Vec::new();
    for &f in &chosen {
        let c = &mesh.faces[f as usize];
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            if !directed.contains(&(b, a)) {
                border.push((a, b));
            }
        }
    }
    if border.is_empty() {
        return Err(EditError::WholeSurface);
    }

    // Border points get a twin copy that the cap will use; the old point stays
    // with the surrounding surface.
    let mut out = mesh.clone();
    let mut copy_of: HashMap<u32, u32> = HashMap::new();
    for &(a, b) in &border {
        for v in [a, b] {
            copy_of.entry(v).or_insert_with(|| {
                out.positions.push(mesh.positions[v as usize]);
                (out.positions.len() - 1) as u32
            });
        }
    }
    for &f in &chosen {
        for v in out.faces[f as usize].iter_mut() {
            if let Some(&n) = copy_of.get(v) {
                *v = n;
            }
        }
    }
    let mut side_faces = Vec::new();
    for &(a, b) in &border {
        side_faces.push(out.faces.len() as u32);
        out.faces.push(vec![a, b, copy_of[&b], copy_of[&a]]);
    }

    // Cap points: the copies plus interior points used only by the region.
    let mut cap: Vec<u32> = Vec::new();
    let mut seen = HashSet::new();
    for &f in &chosen {
        for &v in &out.faces[f as usize] {
            if seen.insert(v) {
                cap.push(v);
            }
        }
    }

    HalfEdgeMesh::from_mesh(&out).map_err(EditError::NonManifoldResult)?;
    Ok(Extrusion {
        mesh: out,
        cap_vertices: cap,
        side_faces,
    })
}

/// Extrude and move the cap `distance` along the average direction of the
/// chosen faces (larger faces count for more). Negative goes inward.
pub fn extrude_faces_along_normal(
    mesh: &Mesh,
    faces: &[u32],
    distance: f32,
) -> Result<Extrusion, EditError> {
    let mut ex = extrude_faces(mesh, faces)?;
    let mut sum = Vec3::ZERO;
    let mut seen = HashSet::new();
    for &f in faces.iter().filter(|f| seen.insert(**f)) {
        // Unnormalised Newell sum: its length is twice the face area.
        let c = &mesh.faces[f as usize];
        for i in 0..c.len() {
            let a = mesh.positions[c[i] as usize];
            let b = mesh.positions[c[(i + 1) % c.len()] as usize];
            sum.x += (a.y - b.y) * (a.z + b.z);
            sum.y += (a.z - b.z) * (a.x + b.x);
            sum.z += (a.x - b.x) * (a.y + b.y);
        }
    }
    let len = (sum.x * sum.x + sum.y * sum.y + sum.z * sum.z).sqrt();
    if len < 1e-6 {
        return Err(EditError::NoDirection);
    }
    let offset = sum * (distance / len);
    for &v in &ex.cap_vertices {
        let p = &mut ex.mesh.positions[v as usize];
        *p = *p + offset;
    }
    Ok(ex)
}

/// Extrude the faces currently selected on `node`, as one undo step.
///
/// `distance` is in the object's own units (before its transform). The same
/// faces stay selected afterwards, now as the cap, so the extrude can be
/// repeated or the cap moved on. Selected points and edges are dropped, since
/// their numbers no longer mean the same thing. If anything fails, the scene
/// and history are left exactly as they were.
pub fn extrude_selected_faces(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    distance: f32,
) -> Result<Extrusion, EditError> {
    let before = scene
        .get(node)
        .ok_or(EditError::Scene(SceneError::NoSuchNode(node)))?
        .mesh
        .clone()
        .ok_or(EditError::Scene(SceneError::NoMesh(node)))?;
    let faces: Vec<u32> = scene
        .selection()
        .elements()
        .filter(|e| e.node == node)
        .filter_map(|e| match e.kind {
            ElementKind::Face(f) => Some(f),
            _ => None,
        })
        .collect();
    let extrusion = extrude_faces_along_normal(&before, &faces, distance)?;

    let old_selection = scene.selection().clone();
    let mut new_selection = old_selection.without_elements();
    for &f in &faces {
        new_selection = new_selection.with_element(
            Element {
                node,
                kind: ElementKind::Face(f),
            },
            SelectOp::Add,
        );
    }
    let command = Command::Group(vec![
        Command::SetMesh {
            id: node,
            before,
            after: extrusion.mesh.clone(),
        },
        Command::SetSelection {
            before: old_selection,
            after: new_selection,
        },
    ]);
    history.execute(scene, command).map_err(EditError::Scene)?;
    Ok(extrusion)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::{cuboid, cylinder, plane};

    const EPS: f32 = 1e-4;

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }
    fn he(m: &Mesh) -> HalfEdgeMesh {
        HalfEdgeMesh::from_mesh(m).unwrap()
    }

    #[test]
    fn top_of_cube_grows_a_block() {
        let ex = extrude_faces_along_normal(&cube(), &[5], 1.0).unwrap();
        let m = &ex.mesh;
        assert_eq!(m.faces.len(), 10);
        assert_eq!(m.positions.len(), 12);
        assert!(m.is_closed());
        assert_eq!(he(m).euler_characteristic(), 2);
        assert!((m.signed_volume() - 12.0).abs() < EPS);
        assert_eq!(ex.side_faces.len(), 4);
        assert_eq!(ex.cap_vertices.len(), 4);
        for &v in &ex.cap_vertices {
            assert!((m.positions[v as usize].y - 2.0).abs() < EPS);
        }
    }

    #[test]
    fn negative_distance_digs_in() {
        let ex = extrude_faces_along_normal(&cube(), &[5], -0.5).unwrap();
        assert!(ex.mesh.is_closed());
        assert!((ex.mesh.signed_volume() - 6.0).abs() < EPS);
    }

    #[test]
    fn neighbouring_faces_share_no_wall() {
        // top (5) and front (1) share an edge.
        let ex = extrude_faces_along_normal(&cube(), &[5, 1], 0.5).unwrap();
        assert_eq!(ex.side_faces.len(), 6);
        assert_eq!(ex.mesh.positions.len(), 14);
        assert_eq!(ex.mesh.faces.len(), 12);
        assert!(ex.mesh.is_closed());
        assert_eq!(he(&ex.mesh).euler_characteristic(), 2);
    }

    #[test]
    fn interior_points_are_reused() {
        // 2x2 grid of quads.
        let mut m = Mesh::new();
        for z in 0..3 {
            for x in 0..3 {
                m.positions.push(Vec3::new(x as f32, 0.0, z as f32));
            }
        }
        for z in 0..2u32 {
            for x in 0..2u32 {
                let i = z * 3 + x;
                m.faces.push(vec![i, i + 3, i + 4, i + 1]);
            }
        }
        assert!((m.face_normal(0).y - 1.0).abs() < EPS);
        let ex = extrude_faces_along_normal(&m, &[0, 1, 2, 3], 1.0).unwrap();
        assert_eq!(ex.mesh.positions.len(), 9 + 8);
        assert_eq!(ex.mesh.faces.len(), 4 + 8);
        assert_eq!(he(&ex.mesh).euler_characteristic(), 1);
        // The centre point moved up with the cap.
        assert!((ex.mesh.positions[4].y - 1.0).abs() < EPS);
    }

    #[test]
    fn single_plane_quad() {
        let ex = extrude_faces_along_normal(&plane(2.0, 2.0), &[0], 1.0).unwrap();
        assert_eq!(ex.mesh.faces.len(), 5);
        assert_eq!(he(&ex.mesh).euler_characteristic(), 1);
    }

    #[test]
    fn errors() {
        assert_eq!(
            extrude_faces(&cube(), &[]).unwrap_err(),
            EditError::NothingSelected
        );
        assert_eq!(
            extrude_faces(&cube(), &[9]).unwrap_err(),
            EditError::FaceOutOfRange(9)
        );
        assert_eq!(
            extrude_faces(&cube(), &[0, 1, 2, 3, 4, 5]).unwrap_err(),
            EditError::WholeSurface
        );
    }

    #[test]
    fn duplicates_equal_single() {
        let a = extrude_faces_along_normal(&cube(), &[5, 5, 5], 1.0).unwrap();
        let b = extrude_faces_along_normal(&cube(), &[5], 1.0).unwrap();
        assert_eq!(a.mesh, b.mesh);
    }

    #[test]
    fn caps_keep_numbers_and_others_untouched() {
        let c = cube();
        let ex = extrude_faces(&c, &[5]).unwrap();
        assert_eq!(ex.mesh.faces[..5], c.faces[..5]);
        assert_eq!(ex.mesh.faces[5].len(), 4);
        assert_ne!(ex.mesh.faces[5], c.faces[5]);
        assert_eq!(ex.mesh.positions[..8], c.positions[..]);
    }

    #[test]
    fn cylinder_cap_adds_volume() {
        let c = cylinder(1.0, 2.0, 12);
        let before = c.signed_volume();
        let top = (0..c.faces.len())
            .find(|&f| c.faces[f].len() == 12 && c.face_normal(f).y > 0.9)
            .unwrap() as u32;
        let area = {
            let n = c.faces[top as usize].len();
            let a = c.positions[c.faces[top as usize][0] as usize];
            let mut s = 0.0;
            for i in 1..n - 1 {
                let b = c.positions[c.faces[top as usize][i] as usize];
                let d = c.positions[c.faces[top as usize][i + 1] as usize];
                let (u, v) = (b - a, d - a);
                let cr = Vec3::new(
                    u.y * v.z - u.z * v.y,
                    u.z * v.x - u.x * v.z,
                    u.x * v.y - u.y * v.x,
                );
                s += 0.5 * (cr.x * cr.x + cr.y * cr.y + cr.z * cr.z).sqrt();
            }
            s
        };
        let ex = extrude_faces_along_normal(&c, &[top], 0.7).unwrap();
        assert!(ex.mesh.is_closed());
        assert!((ex.mesh.signed_volume() - before - area * 0.7).abs() < 1e-3);
    }

    #[test]
    fn opposite_faces_cancel() {
        // top and bottom of the cube have equal and opposite pull.
        assert_eq!(
            extrude_faces_along_normal(&cube(), &[5, 4], 1.0).unwrap_err(),
            EditError::NoDirection
        );
    }

    #[test]
    fn corner_touching_is_refused() {
        let mut m = Mesh::new();
        for z in 0..3 {
            for x in 0..3 {
                m.positions.push(Vec3::new(x as f32, 0.0, z as f32));
            }
        }
        for z in 0..2u32 {
            for x in 0..2u32 {
                let i = z * 3 + x;
                m.faces.push(vec![i, i + 3, i + 4, i + 1]);
            }
        }
        // quads 0 and 3 meet only at the centre point.
        assert!(matches!(
            extrude_faces(&m, &[0, 3]).unwrap_err(),
            EditError::NonManifoldResult(_)
        ));
    }

    mod through_history {
        use super::*;
        use crate::scene::Node;

        fn setup() -> (Scene, History, NodeId) {
            let mut scene = Scene::new();
            let mut history = History::new();
            let id = scene.allocate_id();
            history
                .execute(
                    &mut scene,
                    Command::AddNode(Node {
                        id,
                        name: "Cube".into(),
                        parent: None,
                        transform: crate::math::Transform::IDENTITY,
                        mesh: Some(cube()),
                    }),
                )
                .unwrap();
            (scene, history, id)
        }

        fn select_face(scene: &mut Scene, history: &mut History, id: NodeId, f: u32) {
            let after = scene
                .selection()
                .with_node(id, SelectOp::Replace)
                .with_element(
                    Element {
                        node: id,
                        kind: ElementKind::Face(f),
                    },
                    SelectOp::Add,
                );
            history.select(scene, after).unwrap();
        }

        #[test]
        fn extrude_undo_redo_is_one_step() {
            let (mut scene, mut history, id) = setup();
            select_face(&mut scene, &mut history, id, 5);
            let sel_before = scene.selection().clone();
            let mesh_before = scene.get(id).unwrap().mesh.clone();

            extrude_selected_faces(&mut scene, &mut history, id, 1.0).unwrap();
            let mesh_after = scene.get(id).unwrap().mesh.clone();
            assert_eq!(mesh_after.as_ref().unwrap().faces.len(), 10);
            // The cap stays selected.
            assert!(scene.selection().contains_element(Element {
                node: id,
                kind: ElementKind::Face(5)
            }));

            history.undo(&mut scene).unwrap();
            assert_eq!(scene.get(id).unwrap().mesh, mesh_before);
            assert_eq!(scene.selection(), &sel_before);

            history.redo(&mut scene).unwrap();
            assert_eq!(scene.get(id).unwrap().mesh, mesh_after);
        }

        #[test]
        fn failure_changes_nothing() {
            let (mut scene, mut history, id) = setup();
            // No faces selected.
            assert_eq!(
                extrude_selected_faces(&mut scene, &mut history, id, 1.0).unwrap_err(),
                EditError::NothingSelected
            );
            assert_eq!(
                extrude_selected_faces(&mut scene, &mut history, NodeId(99), 1.0).unwrap_err(),
                EditError::Scene(SceneError::NoSuchNode(NodeId(99)))
            );
            // Only the AddNode is on the undo stack.
            assert!(history.undo(&mut scene).unwrap());
            assert!(!history.can_undo());
        }
    }
}
