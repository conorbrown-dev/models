//! Mesh editing operations. Each one takes a mesh and returns a new mesh,
//! never changing the original, so callers (and undo) can keep the old one.

use crate::halfedge::{HalfEdgeError, HalfEdgeMesh};
use crate::history::{Command, History};
use crate::math::Vec3;
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::{Element, ElementKind, SelectOp, Selection};
use std::collections::{HashMap, HashSet};

/// Why an edit could not be done.
#[derive(Clone, Debug, PartialEq)]
pub enum EditError {
    /// No faces were given.
    NothingSelected,
    /// No edges were given (edge bevel).
    NoEdgesSelected,
    /// No points were given (point bevel).
    NoPointsSelected,
    /// A loop cut needs at least one cut.
    ZeroCuts,
    /// A bevel width must be a positive number.
    InvalidWidth,
    /// A bevel needs at least one segment.
    ZeroSegments,
    /// The bevel is wider than the edges it has to slide along.
    WidthTooLarge,
    /// A bevelled edge lies on an open border (only one face touches it).
    BoundaryEdge(u32, u32),
    /// A bevelled edge ends at a point on an open border.
    BoundaryVertex(u32),
    /// A face corner at this point is too flat, too sharp, or bends the
    /// wrong way for the bevel to be measured.
    BadCorner(u32),
    /// Subdividing needs at least one level.
    ZeroLevels,
    /// Subdividing again would make the mesh too large to handle.
    TooLarge,
    /// The edge given does not exist in the mesh.
    EdgeNotFound(u32, u32),
    /// The point given is not used by any face.
    VertexNotFound(u32),
    /// The ring of faces would pass through the same face twice (once along
    /// each direction), which cannot be split cleanly.
    LoopCrossesItself,
    /// The scene-level loop cut wants exactly one selected edge.
    NeedOneEdge(usize),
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
            EditError::NoEdgesSelected => write!(f, "no edges selected"),
            EditError::NoPointsSelected => write!(f, "no points selected"),
            EditError::ZeroLevels => write!(f, "subdivision needs at least one level"),
            EditError::TooLarge => write!(f, "that would make the mesh too large"),
            EditError::ZeroSegments => write!(f, "a bevel needs at least one segment"),
            EditError::InvalidWidth => write!(f, "the bevel width must be a positive number"),
            EditError::WidthTooLarge => write!(f, "the bevel is wider than the edges allow"),
            EditError::BoundaryEdge(a, b) => {
                write!(f, "the edge between {a} and {b} is on an open border")
            }
            EditError::BoundaryVertex(v) => {
                write!(
                    f,
                    "point {v} is on an open border, which bevel does not support"
                )
            }
            EditError::BadCorner(v) => write!(f, "the corner at point {v} cannot be bevelled"),
            EditError::ZeroCuts => write!(f, "a loop cut needs at least one cut"),
            EditError::EdgeNotFound(a, b) => write!(f, "there is no edge between {a} and {b}"),
            EditError::VertexNotFound(v) => write!(f, "point {v} is not used by any face"),
            EditError::LoopCrossesItself => write!(f, "the edge loop crosses itself"),
            EditError::NeedOneEdge(n) => {
                write!(f, "select exactly one edge to cut (found {n})")
            }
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

    let kinds: Vec<ElementKind> = faces.iter().map(|&f| ElementKind::Face(f)).collect();
    commit_mesh_edit(scene, history, node, before, extrusion.mesh.clone(), &kinds)?;
    Ok(extrusion)
}

/// The selection after a mesh edit: the same objects, with only `select`
/// chosen inside `node` (the old part numbers no longer mean the same thing).
pub(crate) fn selection_after_edit(
    old: &Selection,
    node: NodeId,
    select: &[ElementKind],
) -> Selection {
    let mut next = old.without_elements();
    for &kind in select {
        next = next.with_element(Element { node, kind }, SelectOp::Add);
    }
    next
}

/// Record a mesh change plus "these parts are now selected" as one undo step.
pub(crate) fn commit_mesh_edit(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    before: Mesh,
    after: Mesh,
    select: &[ElementKind],
) -> Result<(), EditError> {
    let old_selection = scene.selection().clone();
    let new_selection = selection_after_edit(&old_selection, node, select);
    let command = Command::Group(vec![
        Command::SetMesh {
            id: node,
            before,
            after,
        },
        Command::SetSelection {
            before: old_selection,
            after: new_selection,
        },
    ]);
    history.execute(scene, command).map_err(EditError::Scene)
}

/// The outcome of a loop cut.
#[derive(Clone, Debug)]
pub struct LoopCut {
    pub mesh: Mesh,
    /// The points added along the cut edges.
    pub new_vertices: Vec<u32>,
    /// The new edges running around the loop (one set per cut).
    pub new_edges: Vec<(u32, u32)>,
}

/// New points on one edge, with the (start, end) direction they run in.
type CutPoints = ((u32, u32), Vec<u32>);

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// One quad the loop passes through: the edge it enters by and the edge on
/// the far side it leaves by. Both are stored with matching direction, so
/// "start" on one side corresponds to "start" on the other.
struct Step {
    face: usize,
    entering: (u32, u32),
    opposite: (u32, u32),
}

/// Which corner of a quad starts the given edge (in either direction).
fn quad_rotation(corners: &[u32], edge: (u32, u32)) -> Option<usize> {
    (0..4).find(|&i| {
        let (p, q) = (corners[i], corners[(i + 1) % 4]);
        (p, q) == edge || (q, p) == edge
    })
}

/// Walk from an edge across quads, always leaving by the opposite side.
/// Returns true if it came back around to the starting edge.
fn walk(
    mesh: &Mesh,
    faces_of: &HashMap<(u32, u32), Vec<usize>>,
    start: (u32, u32),
    first_face: usize,
    visited: &mut HashSet<usize>,
    steps: &mut Vec<Step>,
    loop_edges: &mut Vec<(u32, u32)>,
) -> Result<bool, EditError> {
    let (mut cur, mut face) = (start, first_face);
    loop {
        let c = &mesh.faces[face];
        if c.len() != 4 {
            return Ok(false);
        }
        if !visited.insert(face) {
            return Err(EditError::LoopCrossesItself);
        }
        let i = quad_rotation(c, cur).expect("the face was found through this edge");
        let (p, r, s) = (c[i], c[(i + 2) % 4], c[(i + 3) % 4]);
        let opposite = if p == cur.0 { (s, r) } else { (r, s) };
        steps.push(Step {
            face,
            entering: cur,
            opposite,
        });
        if key(opposite.0, opposite.1) == key(start.0, start.1) {
            return Ok(true);
        }
        loop_edges.push(opposite);
        match faces_of[&key(opposite.0, opposite.1)]
            .iter()
            .copied()
            .find(|&f| f != face)
        {
            None => return Ok(false),
            Some(next) => {
                cur = opposite;
                face = next;
            }
        }
    }
}

/// The most cuts one loop cut may make.
pub const MAX_CUTS: u32 = 64;

/// Cut a ring of faces in two (or more) along the given edge.
///
/// From the chosen edge, step into each face beside it and leave by the edge
/// on the opposite side; keep going until the loop closes up or runs into an
/// open border or a face that is not four-sided. Every edge crossed gets
/// `cuts` new points, evenly spaced, and every four-sided face on the way is
/// split into `cuts + 1` strips.
///
/// A face that is not four-sided at the end of the loop is not split; it just
/// gains the new point on its edge, so no cracks open up in the surface.
/// The first piece of each split face keeps the old face number; the other
/// pieces are added at the end.
pub fn loop_cut(mesh: &Mesh, edge: (u32, u32), cuts: u32) -> Result<LoopCut, EditError> {
    if cuts == 0 {
        return Err(EditError::ZeroCuts);
    }
    if cuts > MAX_CUTS {
        return Err(EditError::TooLarge);
    }
    HalfEdgeMesh::from_mesh(mesh).map_err(EditError::BadMesh)?;
    let mut faces_of: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (fi, c) in mesh.faces.iter().enumerate() {
        for i in 0..c.len() {
            faces_of
                .entry(key(c[i], c[(i + 1) % c.len()]))
                .or_default()
                .push(fi);
        }
    }
    let start_faces = faces_of
        .get(&key(edge.0, edge.1))
        .ok_or(EditError::EdgeNotFound(edge.0, edge.1))?
        .clone();

    let mut visited = HashSet::new();
    let mut steps = Vec::new();
    let mut loop_edges = vec![edge];
    for &first in &start_faces {
        let closed = walk(
            mesh,
            &faces_of,
            edge,
            first,
            &mut visited,
            &mut steps,
            &mut loop_edges,
        )?;
        if closed {
            break;
        }
    }

    // New points along every crossed edge, remembered with the direction
    // they were laid out in.
    let mut out = mesh.clone();
    let mut cut_points: HashMap<(u32, u32), CutPoints> = HashMap::new();
    let mut new_vertices = Vec::new();
    for &(s, e) in &loop_edges {
        let (a, b) = (mesh.positions[s as usize], mesh.positions[e as usize]);
        let mut points = Vec::new();
        for k in 1..=cuts {
            let t = k as f32 / (cuts + 1) as f32;
            out.positions.push(a + (b - a) * t);
            points.push((out.positions.len() - 1) as u32);
        }
        new_vertices.extend(&points);
        cut_points.insert(key(s, e), ((s, e), points));
    }
    let along = |from: u32, e: (u32, u32)| -> Vec<u32> {
        let ((start, _), points) = &cut_points[&key(e.0, e.1)];
        if *start == from {
            points.clone()
        } else {
            points.iter().rev().copied().collect()
        }
    };

    // Split the four-sided faces on the loop.
    let split: HashSet<usize> = steps.iter().map(|s| s.face).collect();
    let mut appended = Vec::new();
    let mut new_edges = Vec::new();
    let n = cuts as usize;
    for step in &steps {
        let c = &mesh.faces[step.face];
        let i = quad_rotation(c, step.entering).expect("the loop passes through this face");
        let (p, q, r, s) = (c[i], c[(i + 1) % 4], c[(i + 2) % 4], c[(i + 3) % 4]);
        let mut near = vec![p];
        near.extend(along(p, step.entering));
        near.push(q);
        let mut far = vec![s];
        far.extend(along(s, step.opposite));
        far.push(r);
        for k in 0..=n {
            let piece = vec![near[k], near[k + 1], far[k + 1], far[k]];
            if k == 0 {
                out.faces[step.face] = piece;
            } else {
                appended.push(piece);
            }
        }
        for k in 1..=n {
            new_edges.push((near[k], far[k]));
        }
    }
    // Other faces touching a cut edge just gain the new points.
    for (fi, c) in mesh.faces.iter().enumerate() {
        if split.contains(&fi) {
            continue;
        }
        let mut corners = Vec::new();
        let mut changed = false;
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            corners.push(a);
            if cut_points.contains_key(&key(a, b)) {
                changed = true;
                corners.extend(along(a, (a, b)));
            }
        }
        if changed {
            out.faces[fi] = corners;
        }
    }
    out.faces.extend(appended);

    HalfEdgeMesh::from_mesh(&out).map_err(EditError::NonManifoldResult)?;
    Ok(LoopCut {
        mesh: out,
        new_vertices,
        new_edges,
    })
}

/// Loop cut along the one edge selected on `node`, as one undo step. The new
/// edges around the loop become the selection.
pub fn loop_cut_selected_edge(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    cuts: u32,
) -> Result<LoopCut, EditError> {
    let before = scene
        .get(node)
        .ok_or(EditError::Scene(SceneError::NoSuchNode(node)))?
        .mesh
        .clone()
        .ok_or(EditError::Scene(SceneError::NoMesh(node)))?;
    let edges: Vec<(u32, u32)> = scene
        .selection()
        .elements()
        .filter(|e| e.node == node)
        .filter_map(|e| match e.kind {
            ElementKind::Edge(a, b) => Some((a, b)),
            _ => None,
        })
        .collect();
    if edges.len() != 1 {
        return Err(EditError::NeedOneEdge(edges.len()));
    }
    let cut = loop_cut(&before, edges[0], cuts)?;
    let kinds: Vec<ElementKind> = cut
        .new_edges
        .iter()
        .map(|&(a, b)| ElementKind::edge(a, b))
        .collect();
    commit_mesh_edit(scene, history, node, before, cut.mesh.clone(), &kinds)?;
    Ok(cut)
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

#[cfg(test)]
mod loop_cut_tests {
    use super::*;
    use crate::primitives::cuboid;

    const EPS: f32 = 1e-4;

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }
    fn euler(m: &Mesh) -> i64 {
        HalfEdgeMesh::from_mesh(m).unwrap().euler_characteristic()
    }
    /// 3x3 grid of quads in the ground plane, 4x4 points.
    fn grid() -> Mesh {
        let mut m = Mesh::new();
        for z in 0..4 {
            for x in 0..4 {
                m.positions.push(Vec3::new(x as f32, 0.0, z as f32));
            }
        }
        for z in 0..3u32 {
            for x in 0..3u32 {
                let i = z * 4 + x;
                m.faces.push(vec![i, i + 4, i + 5, i + 1]);
            }
        }
        m
    }

    #[test]
    fn one_cut_around_a_cube() {
        let lc = loop_cut(&cube(), (0, 1), 1).unwrap();
        assert_eq!(lc.new_vertices.len(), 4);
        assert_eq!(lc.mesh.positions.len(), 12);
        assert_eq!(lc.mesh.faces.len(), 10);
        assert!(lc.mesh.is_closed());
        assert_eq!(euler(&lc.mesh), 2);
        assert_eq!(lc.new_edges.len(), 4);
        // Cutting flat faces changes no shape.
        assert!((lc.mesh.signed_volume() - 8.0).abs() < EPS);
        // The new points sit in the middle of the x edges.
        for &v in &lc.new_vertices {
            assert!(lc.mesh.positions[v as usize].x.abs() < EPS);
        }
    }

    #[test]
    fn same_loop_from_any_edge_of_it() {
        let a = loop_cut(&cube(), (0, 1), 1).unwrap();
        let b = loop_cut(&cube(), (7, 6), 1).unwrap();
        assert_eq!(a.mesh.faces.len(), b.mesh.faces.len());
        assert_eq!(a.mesh.positions.len(), b.mesh.positions.len());
    }

    #[test]
    fn several_cuts_are_evenly_spaced_and_lie_flat() {
        let lc = loop_cut(&cube(), (0, 1), 2).unwrap();
        assert_eq!(lc.mesh.positions.len(), 8 + 8);
        assert_eq!(lc.mesh.faces.len(), 6 + 8);
        assert!(lc.mesh.is_closed());
        assert_eq!(euler(&lc.mesh), 2);
        assert!((lc.mesh.signed_volume() - 8.0).abs() < EPS);
        // Each cut line stays in one plane across x: both ends share an x,
        // and the two cuts are at one third and two thirds along the edge.
        let mut xs = Vec::new();
        for &(a, b) in &lc.new_edges {
            let (pa, pb) = (lc.mesh.positions[a as usize], lc.mesh.positions[b as usize]);
            assert!((pa.x - pb.x).abs() < EPS, "cut line is slanted");
            xs.push(pa.x);
        }
        for x in xs {
            assert!((x.abs() - 1.0 / 3.0).abs() < EPS, "bad spacing {x}");
        }
    }

    #[test]
    fn open_loop_across_a_grid() {
        // Edge between points 5 and 6 runs along x through the middle row...
        // cutting it crosses all three quads of the column.
        let lc = loop_cut(&grid(), (5, 6), 1).unwrap();
        assert_eq!(lc.new_vertices.len(), 4);
        assert_eq!(lc.mesh.faces.len(), 9 + 3);
        assert_eq!(euler(&lc.mesh), 1);
        assert!(!lc.mesh.is_closed());
    }

    #[test]
    fn spacing_follows_the_same_direction_on_every_edge() {
        let lc = loop_cut(&grid(), (5, 6), 2).unwrap();
        // The edge runs along x, so the cut lines run along z: both ends
        // share an x, and the two lines sit a third and two thirds along.
        for &(a, b) in &lc.new_edges {
            let (pa, pb) = (lc.mesh.positions[a as usize], lc.mesh.positions[b as usize]);
            assert!((pa.x - pb.x).abs() < EPS, "cut line is slanted");
            let f = pa.x.fract();
            assert!((f - 1.0 / 3.0).abs() < EPS || (f - 2.0 / 3.0).abs() < EPS);
        }
    }

    #[test]
    fn stops_at_a_triangle_without_leaving_a_crack() {
        let mut m = Mesh::new();
        m.positions = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(0.5, 0.0, -1.0),
        ];
        // The quad and the triangle meet on the edge between 0 and 1.
        m.faces = vec![vec![0, 3, 2, 1], vec![0, 1, 4]];
        let lc = loop_cut(&m, (0, 1), 1).unwrap();
        assert_eq!(lc.mesh.faces.len(), 3);
        assert_eq!(lc.mesh.faces[1].len(), 4, "triangle gains the new point");
        assert_eq!(euler(&lc.mesh), 1);
    }

    #[test]
    fn errors() {
        assert_eq!(
            loop_cut(&cube(), (0, 1), 0).unwrap_err(),
            EditError::ZeroCuts
        );
        assert_eq!(
            loop_cut(&cube(), (0, 1), MAX_CUTS + 1).unwrap_err(),
            EditError::TooLarge
        );
        assert!(loop_cut(&cube(), (0, 1), MAX_CUTS).is_ok());
        // 0 and 2 are opposite corners of the back face: not an edge.
        assert_eq!(
            loop_cut(&cube(), (0, 2), 1).unwrap_err(),
            EditError::EdgeNotFound(0, 2)
        );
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

        fn select_edge(scene: &mut Scene, history: &mut History, id: NodeId, a: u32, b: u32) {
            let after = scene
                .selection()
                .with_node(id, SelectOp::Replace)
                .with_element(
                    Element {
                        node: id,
                        kind: ElementKind::edge(a, b),
                    },
                    SelectOp::Add,
                );
            history.select(scene, after).unwrap();
        }

        #[test]
        fn cut_selects_the_new_loop_and_undoes_in_one_step() {
            let (mut scene, mut history, id) = setup();
            select_edge(&mut scene, &mut history, id, 0, 1);
            let mesh_before = scene.get(id).unwrap().mesh.clone();
            let sel_before = scene.selection().clone();

            let lc = loop_cut_selected_edge(&mut scene, &mut history, id, 1).unwrap();
            assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &lc.mesh);
            assert_eq!(scene.selection().elements().count(), 4);
            for &(a, b) in &lc.new_edges {
                assert!(scene.selection().contains_element(Element {
                    node: id,
                    kind: ElementKind::edge(a, b)
                }));
            }

            history.undo(&mut scene).unwrap();
            assert_eq!(scene.get(id).unwrap().mesh, mesh_before);
            assert_eq!(scene.selection(), &sel_before);
            history.redo(&mut scene).unwrap();
            assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &lc.mesh);
        }

        #[test]
        fn needs_exactly_one_edge() {
            let (mut scene, mut history, id) = setup();
            assert_eq!(
                loop_cut_selected_edge(&mut scene, &mut history, id, 1).unwrap_err(),
                EditError::NeedOneEdge(0)
            );
            select_edge(&mut scene, &mut history, id, 0, 1);
            let two = scene.selection().with_element(
                Element {
                    node: id,
                    kind: ElementKind::edge(2, 3),
                },
                SelectOp::Add,
            );
            history.select(&mut scene, two).unwrap();
            assert_eq!(
                loop_cut_selected_edge(&mut scene, &mut history, id, 1).unwrap_err(),
                EditError::NeedOneEdge(2)
            );
        }
    }
}
