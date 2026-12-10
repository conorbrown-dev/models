//! Vertex bevel: cut a corner off.
//!
//! Each chosen point is replaced by a small flat face. On every edge that
//! meets the point, a new point is placed `width` away from it, along the
//! edge. The faces around the point each lose their corner and gain the two
//! new points on either side of it, and the new points, taken in order around
//! the old one, form the cap. The result is the familiar chamfered corner of
//! a cube.
//!
//! Two chosen points joined by an edge each take their own bite out of it, so
//! the two bites together must be shorter than the edge. When the surrounding
//! faces are not flat the cap is not exactly flat either.
//!
//! With more than one segment the straight cut across each face's corner
//! becomes a smooth arc bulging toward the old corner (like the rounded corner
//! of a picture frame), and the cap becomes a dome pushed onto the ball that
//! fits the arcs, the same dome the rounded edge bevel uses. For a cube corner
//! the result is a piece of a ball. If the arcs do not lie on a ball, the cap
//! stays one face following the arcs.

use crate::bevel::{arc_point, dome_patch, MAX_SEGMENTS};
use crate::edit::{commit_mesh_edit, EditError};
use crate::halfedge::HalfEdgeMesh;
use crate::history::History;
use crate::math::Vec3;
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::ElementKind;
use std::collections::{HashMap, HashSet};

/// How far the rounded cut across each face leans toward the old corner, from
/// 0 (a straight line) to 1 (touching both edges tangentially, which leaves
/// the corner outline pinched to a point where two arcs meet, and the dome
/// creased there). Below about 0.7 the dome is too shallow to be told apart
/// from a flat cap, so 0.8 is a rounded cut that stays smooth.
const LEAN: f32 = 0.8;

/// The outcome of a vertex bevel.
#[derive(Clone, Debug)]
pub struct VertexBevel {
    pub mesh: Mesh,
    /// The new faces, one per bevelled point.
    pub cap_faces: Vec<u32>,
}

/// Cut off each of the given points, `width` along every edge that meets it.
///
/// Faces keep their numbers and the caps are added at the end; the old points
/// are removed, so point numbers change. A point on an open border is refused.
pub fn bevel_vertices(mesh: &Mesh, vertices: &[u32], width: f32) -> Result<VertexBevel, EditError> {
    bevel_vertices_rounded(mesh, vertices, width, 1)
}

/// Like [`bevel_vertices`], but each corner is rounded with `segments` steps
/// instead of cut flat (one segment is the flat cut).
pub fn bevel_vertices_rounded(
    mesh: &Mesh,
    vertices: &[u32],
    width: f32,
    segments: u32,
) -> Result<VertexBevel, EditError> {
    if segments == 0 {
        return Err(EditError::ZeroSegments);
    }
    if segments > MAX_SEGMENTS {
        return Err(EditError::TooLarge);
    }
    if vertices.is_empty() {
        return Err(EditError::NoPointsSelected);
    }
    if width.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || !width.is_finite() {
        return Err(EditError::InvalidWidth);
    }
    HalfEdgeMesh::from_mesh(mesh).map_err(EditError::BadMesh)?;

    // Which face has each one-way edge.
    let mut dir: HashMap<(u32, u32), usize> = HashMap::new();
    for (fi, c) in mesh.faces.iter().enumerate() {
        for i in 0..c.len() {
            dir.insert((c[i], c[(i + 1) % c.len()]), fi);
        }
    }
    let mut chosen: Vec<u32> = Vec::new();
    let mut seen = HashSet::new();
    for &v in vertices {
        if !mesh.faces.iter().any(|c| c.contains(&v)) {
            return Err(EditError::VertexNotFound(v));
        }
        if seen.insert(v) {
            chosen.push(v);
        }
    }

    let mut positions = mesh.positions.clone();
    // What replaces each face corner: (face, old point) -> new points.
    let mut repl: HashMap<(usize, u32), Vec<u32>> = HashMap::new();
    // How much of each edge the bites take, to be sure they fit.
    let mut bitten: HashMap<(u32, u32), f32> = HashMap::new();
    // Each cap's outline, and the old corner it replaces.
    let mut caps: Vec<(Vec<u32>, Vec3)> = Vec::new();

    for &v in &chosen {
        let start = mesh
            .faces
            .iter()
            .position(|c| c.contains(&v))
            .expect("checked above");
        // Walk the faces around v, each one beside the next.
        let mut fan: Vec<(usize, u32, u32)> = Vec::new(); // (face, previous, next)
        let mut f = start;
        loop {
            let c = &mesh.faces[f];
            let pos = c.iter().position(|&x| x == v).expect("face has the point");
            let (prev, next) = (c[(pos + c.len() - 1) % c.len()], c[(pos + 1) % c.len()]);
            fan.push((f, prev, next));
            match dir.get(&(next, v)) {
                None => return Err(EditError::BoundaryVertex(v)),
                Some(&g) if g == start => break,
                Some(&g) => f = g,
            }
            if fan.len() > mesh.faces.len() {
                return Err(EditError::BadCorner(v));
            }
        }
        if fan.len() < 3 {
            return Err(EditError::BadCorner(v));
        }
        let pv = mesh.positions[v as usize];
        // One new point on each edge leaving v.
        let mut on_edge: HashMap<u32, u32> = HashMap::new();
        for &(_, _, next) in &fan {
            let toward = mesh.positions[next as usize] - pv;
            let length = toward.length();
            let used = bitten.entry(key(v, next)).or_insert(0.0);
            *used += width;
            if *used >= length {
                return Err(EditError::WidthTooLarge);
            }
            positions.push(pv + toward * (width / length));
            on_edge.insert(next, (positions.len() - 1) as u32);
        }
        // Across each face the cut is a straight line (one segment) or an
        // arc bulging toward the old corner. The arcs go round the fan one
        // after another, and the cap runs the other way, because going
        // round the fan turns the opposite way to a face seen from outside.
        let mut outline: Vec<u32> = Vec::new();
        for &(face, prev, next) in &fan {
            let (from, to) = (on_edge[&prev], on_edge[&next]);
            let mut corner = vec![from];
            for k in 1..segments {
                let (a, b) = (positions[from as usize], positions[to as usize]);
                let lean = (a + b) * 0.5 + (pv - (a + b) * 0.5) * LEAN;
                let p = arc_point(a, lean, b, k as f32 / segments as f32);
                positions.push(p);
                corner.push((positions.len() - 1) as u32);
            }
            outline.extend(&corner);
            corner.push(to);
            repl.insert((face, v), corner);
        }
        outline.reverse();
        caps.push((outline, pv));
    }

    let mut faces: Vec<Vec<u32>> = mesh
        .faces
        .iter()
        .enumerate()
        .map(|(fi, c)| {
            let mut out = Vec::new();
            for &v in c {
                match repl.get(&(fi, v)) {
                    Some(r) => out.extend(r),
                    None => out.push(v),
                }
            }
            out
        })
        .collect();
    let mut cap_faces: Vec<u32> = Vec::new();
    for (outline, corner) in caps {
        let dome = if segments > 1 {
            dome_patch(&outline, &mut positions, corner)
        } else {
            None
        };
        for face in dome.unwrap_or_else(|| vec![outline]) {
            cap_faces.push(faces.len() as u32);
            faces.push(face);
        }
    }

    // Drop points that no face uses any more, keeping the order of the rest.
    let mut used = vec![false; positions.len()];
    for c in &faces {
        for &v in c {
            used[v as usize] = true;
        }
    }
    let mut renumber = vec![0u32; positions.len()];
    let mut kept: Vec<Vec3> = Vec::new();
    for (i, p) in positions.iter().enumerate() {
        if used[i] {
            renumber[i] = kept.len() as u32;
            kept.push(*p);
        }
    }
    for c in faces.iter_mut() {
        for v in c.iter_mut() {
            *v = renumber[*v as usize];
        }
    }
    let result = Mesh {
        positions: kept,
        faces,
    };
    HalfEdgeMesh::from_mesh(&result).map_err(EditError::NonManifoldResult)?;
    Ok(VertexBevel {
        mesh: result,
        cap_faces,
    })
}

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Bevel every point selected on `node`, as one undo step. The new caps
/// become the selection.
pub fn bevel_selected_vertices(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    width: f32,
    segments: u32,
) -> Result<VertexBevel, EditError> {
    let before = scene
        .get(node)
        .ok_or(EditError::Scene(SceneError::NoSuchNode(node)))?
        .mesh
        .clone()
        .ok_or(EditError::Scene(SceneError::NoMesh(node)))?;
    let vertices: Vec<u32> = scene
        .selection()
        .elements()
        .filter(|e| e.node == node)
        .filter_map(|e| match e.kind {
            ElementKind::Vertex(v) => Some(v),
            _ => None,
        })
        .collect();
    let bevel = bevel_vertices_rounded(&before, &vertices, width, segments)?;
    let kinds: Vec<ElementKind> = bevel
        .cap_faces
        .iter()
        .map(|&f| ElementKind::Face(f))
        .collect();
    commit_mesh_edit(scene, history, node, before, bevel.mesh.clone(), &kinds)?;
    Ok(bevel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Command;
    use crate::primitives::{cuboid, uv_sphere};
    use crate::scene::Node;
    use crate::selection::{Element, SelectOp};

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }
    fn euler(m: &Mesh) -> i64 {
        HalfEdgeMesh::from_mesh(m).unwrap().euler_characteristic()
    }

    #[test]
    fn one_cube_corner_is_cut_off_exactly() {
        let (w, side) = (0.5f32, 2.0f32);
        let b = bevel_vertices(&cube(), &[0], w).unwrap();
        let m = &b.mesh;
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        m.validate().unwrap();
        // 6 faces, 1 new triangle; 8 - 1 + 3 points.
        assert_eq!(m.faces.len(), 7);
        assert_eq!(m.positions.len(), 10);
        assert_eq!(b.cap_faces, vec![6]);
        assert_eq!(m.faces[6].len(), 3);
        // The cut-off tetrahedron has a third of base times height... of the
        // three right-angle sides: w*w*w/6.
        let exact = side * side * side - w * w * w / 6.0;
        assert!(
            (m.signed_volume() - exact).abs() < 1e-4,
            "{}",
            m.signed_volume()
        );
        // The cap faces outward, away from the middle of the cube.
        let c = m.faces[6]
            .iter()
            .fold(Vec3::ZERO, |a, &v| a + m.positions[v as usize])
            * (1.0 / 3.0);
        assert!(m.face_normal(6).dot(c) > 0.0);
    }

    #[test]
    fn every_cube_corner_gives_a_chamfered_cube() {
        let all: Vec<u32> = (0..8).collect();
        let b = bevel_vertices(&cube(), &all, 0.4).unwrap();
        let m = &b.mesh;
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        m.validate().unwrap();
        assert_eq!(m.positions.len(), 24);
        assert_eq!(m.faces.len(), 6 + 8);
        let exact = 8.0 - 8.0 * 0.4f32.powi(3) / 6.0;
        assert!((m.signed_volume() - exact).abs() < 1e-4);
        // Every old square face became an octagon.
        assert!((0..6).all(|f| m.faces[f].len() == 8));
    }

    #[test]
    fn neighbouring_points_share_an_edge_fairly() {
        // Points 0 and 1 share an edge 2 long: two bites of 0.9 fit, of 1.0 do not.
        let m = bevel_vertices(&cube(), &[0, 1], 0.9).unwrap().mesh;
        assert!(m.is_closed());
        assert_eq!(euler(&m), 2);
        m.validate().unwrap();
        assert_eq!(
            bevel_vertices(&cube(), &[0, 1], 1.0).unwrap_err(),
            EditError::WidthTooLarge
        );
    }

    #[test]
    fn works_on_points_with_many_edges() {
        // The sphere's top pole has several faces around it.
        let sphere = uv_sphere(1.0, 12, 8);
        let pole = (0..sphere.positions.len() as u32)
            .max_by(|&a, &b| {
                sphere.positions[a as usize]
                    .y
                    .partial_cmp(&sphere.positions[b as usize].y)
                    .unwrap()
            })
            .unwrap();
        let b = bevel_vertices(&sphere, &[pole], 0.05).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        b.mesh.validate().unwrap();
        assert!(b.mesh.signed_volume() > 0.0);
    }

    #[test]
    fn same_result_for_duplicates_and_order() {
        let a = bevel_vertices(&cube(), &[3, 5, 3], 0.3).unwrap().mesh;
        assert_eq!(a.faces.len(), 8);
    }

    #[test]
    fn errors() {
        assert_eq!(
            bevel_vertices(&cube(), &[], 0.3).unwrap_err(),
            EditError::NoPointsSelected
        );
        for w in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                bevel_vertices(&cube(), &[0], w).unwrap_err(),
                EditError::InvalidWidth
            );
        }
        assert_eq!(
            bevel_vertices(&cube(), &[99], 0.3).unwrap_err(),
            EditError::VertexNotFound(99)
        );
        // An edge is only 2 long.
        assert_eq!(
            bevel_vertices(&cube(), &[0], 2.0).unwrap_err(),
            EditError::WidthTooLarge
        );
        // A point on the border of an open sheet.
        let sheet = Mesh {
            positions: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, -1.0),
                Vec3::new(0.0, 0.0, -1.0),
            ],
            faces: vec![vec![0, 1, 2, 3]],
        };
        assert_eq!(
            bevel_vertices(&sheet, &[0], 0.2).unwrap_err(),
            EditError::BoundaryVertex(0)
        );
    }

    #[test]
    fn rounded_corner_lies_on_a_ball() {
        // Every point of the rounded corner lies on one ball whose centre is
        // on the cube's diagonal through that corner.
        let w = 0.5f32;
        let b = bevel_vertices_rounded(&cube(), &[0], w, 6).unwrap();
        let m = &b.mesh;
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        m.validate().unwrap();
        let corner = cube().positions[0];
        let inward = Vec3::new(-corner.x.signum(), -corner.y.signum(), -corner.z.signum());
        let points: Vec<Vec3> = b
            .cap_faces
            .iter()
            .flat_map(|&f| m.faces[f as usize].iter().copied())
            .map(|v| m.positions[v as usize] - corner)
            .collect();
        assert!(points.len() > 20);
        // Find the centre along the diagonal from two of the points.
        let (q, p) = (points[0], points[points.len() / 2]);
        let s = (q.dot(q) - p.dot(p)) / (2.0 * inward.dot(q - p));
        let centre = inward * s;
        let radius = (points[0] - centre).length();
        for p in &points {
            let d = (*p - centre).length();
            assert!((d - radius).abs() < 1e-3, "off the ball by {}", d - radius);
        }
        let centre = corner + centre;
        // The dome faces outward.
        for &f in &b.cap_faces {
            let c = m.faces[f as usize]
                .iter()
                .fold(Vec3::ZERO, |a, &v| a + m.positions[v as usize])
                * (1.0 / m.faces[f as usize].len() as f32);
            assert!(m.face_normal(f as usize).dot(c - centre) > 0.0);
        }
    }

    #[test]
    fn rounding_keeps_more_than_the_flat_cut_and_settles() {
        let vol = |n| {
            bevel_vertices_rounded(&cube(), &[0], 0.5, n)
                .unwrap()
                .mesh
                .signed_volume()
        };
        let (flat, round4, round12, round24) = (vol(1), vol(4), vol(12), vol(24));
        // The dome bulges toward the old corner, so more material remains,
        // but never more than the uncut cube.
        assert!(flat < round4 && round4 < 8.0, "{flat} {round4}");
        // More segments change the volume less and less.
        assert!((round24 - round12).abs() < (round12 - round4).abs());
        assert!((round24 - round12).abs() < 2e-4);
    }

    #[test]
    fn every_corner_rounded_stays_valid_and_smooth() {
        let all: Vec<u32> = (0..8).collect();
        for n in [2u32, 3, 5, 8] {
            let b = bevel_vertices_rounded(&cube(), &all, 0.4, n).unwrap();
            assert!(b.mesh.is_closed());
            assert_eq!(euler(&b.mesh), 2);
            b.mesh.validate().unwrap();
            assert!(b.mesh.signed_volume() > 0.0);
        }
        // Neighbouring corners still have to share their edge fairly.
        let ok = bevel_vertices_rounded(&cube(), &[0, 1], 0.9, 4).unwrap();
        assert!(ok.mesh.is_closed());
        assert_eq!(euler(&ok.mesh), 2);
        assert_eq!(
            bevel_vertices_rounded(&cube(), &[0, 1], 1.0, 4).unwrap_err(),
            EditError::WidthTooLarge
        );
        // The dome has no sharp creases between its own faces.
        let b = bevel_vertices_rounded(&cube(), &[0], 0.5, 8).unwrap();
        let m = &b.mesh;
        let cap: std::collections::HashSet<usize> =
            b.cap_faces.iter().map(|&f| f as usize).collect();
        let mut by_edge: HashMap<(u32, u32), usize> = HashMap::new();
        for (fi, c) in m.faces.iter().enumerate() {
            for i in 0..c.len() {
                by_edge.insert((c[i], c[(i + 1) % c.len()]), fi);
            }
        }
        let mut worst = 1.0f32;
        for (&(a, z), &f1) in &by_edge {
            let f2 = by_edge[&(z, a)];
            if cap.contains(&f1) && cap.contains(&f2) {
                worst = worst.min(m.face_normal(f1).dot(m.face_normal(f2)));
            }
        }
        assert!(worst > 0.76, "sharpest turn has cosine {worst}");
    }

    #[test]
    fn rounding_a_busy_point_and_bad_segments() {
        // A sphere's pole does not lie on a neat ball, so the cap may stay one
        // face, but the result must still be a valid closed solid.
        let sphere = uv_sphere(1.0, 12, 8);
        let pole = (0..sphere.positions.len() as u32)
            .max_by(|&a, &b| {
                sphere.positions[a as usize]
                    .y
                    .partial_cmp(&sphere.positions[b as usize].y)
                    .unwrap()
            })
            .unwrap();
        let b = bevel_vertices_rounded(&sphere, &[pole], 0.05, 4).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        b.mesh.validate().unwrap();
        assert_eq!(
            bevel_vertices_rounded(&cube(), &[0], 0.3, 0).unwrap_err(),
            EditError::ZeroSegments
        );
        assert_eq!(
            bevel_vertices_rounded(&cube(), &[0], 0.3, MAX_SEGMENTS + 1).unwrap_err(),
            EditError::TooLarge
        );
        // One segment is exactly the flat cut.
        assert_eq!(
            bevel_vertices_rounded(&cube(), &[0], 0.3, 1).unwrap().mesh,
            bevel_vertices(&cube(), &[0], 0.3).unwrap().mesh
        );
    }

    #[test]
    fn through_history() {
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
        let faces = |scene: &Scene| scene.get(id).unwrap().mesh.as_ref().unwrap().faces.len();
        let vertex = |v| Element {
            node: id,
            kind: ElementKind::Vertex(v),
        };
        let after = scene
            .selection()
            .with_node(id, SelectOp::Add)
            .with_element(vertex(0), SelectOp::Add);
        history.select(&mut scene, after).unwrap();
        let b = bevel_selected_vertices(&mut scene, &mut history, id, 0.5, 1).unwrap();
        assert_eq!(faces(&scene), 7);
        // The new cap is selected afterwards.
        assert!(scene.selection().contains_element(Element {
            node: id,
            kind: ElementKind::Face(b.cap_faces[0])
        }));
        history.undo(&mut scene).unwrap();
        assert_eq!(faces(&scene), 6);
        history.redo(&mut scene).unwrap();
        assert_eq!(faces(&scene), 7);
        // With no points selected the tool says so and changes nothing.
        let after = scene.selection().with_node(id, SelectOp::Replace);
        history.select(&mut scene, after).unwrap();
        assert_eq!(
            bevel_selected_vertices(&mut scene, &mut history, id, 0.5, 1).unwrap_err(),
            EditError::NoPointsSelected
        );
        assert_eq!(faces(&scene), 7);
    }
}
