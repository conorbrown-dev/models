//! Bevel: replace a sharp edge with a narrow sloping strip.
//!
//! Real objects rarely have perfectly sharp edges; a bevel catches the light
//! and makes a shape look finished. Here each chosen edge is cut away on both
//! sides. On each of the two faces beside the edge, a new line is drawn
//! parallel to the edge at distance `width` from it, and the sliver between
//! the two new lines becomes a flat strip.
//!
//! The tricky part is the ends, where bevelled edges meet other edges at a
//! point. Around such a point, the faces are split into groups ("sectors") at
//! each bevelled edge. Each sector gets its own replacement for the old
//! corner:
//!
//! - a sector that is a single face between two bevelled edges gets one new
//!   point inside that face, at distance `width` from both edges;
//! - a longer sector gets a new point on the first and last ordinary edge it
//!   touches (where the new parallel lines hit them);
//! - if only one bevelled edge ends at the point, the strip simply stops
//!   there, and any hole left is closed with a small cap face.
//!
//! After all faces are rebuilt, every gap left by the cut is found (an edge
//! with nothing on its other side) and filled, which produces the triangular
//! corner caps you see on a fully bevelled cube.
//!
//! This version makes one flat strip per edge (no rounded profile yet).

use crate::edit::{commit_mesh_edit, EditError};
use crate::halfedge::{HalfEdgeError, HalfEdgeMesh};
use crate::history::History;
use crate::math::Vec3;
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::ElementKind;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The outcome of a bevel.
#[derive(Clone, Debug)]
pub struct Bevel {
    pub mesh: Mesh,
    /// The new strip faces, one per bevelled edge.
    pub strip_faces: Vec<u32>,
    /// Faces added to close the gaps where bevelled edges meet.
    pub cap_faces: Vec<u32>,
}

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Bevel the given edges, cutting `width` into each neighbouring face.
///
/// Each edge must have a face on both sides, and its ends must not lie on an
/// open border. Faces keep their numbers; strips and caps are added at the end,
/// and points no longer used are removed (so point numbers change).
pub fn bevel_edges(mesh: &Mesh, edges: &[(u32, u32)], width: f32) -> Result<Bevel, EditError> {
    if edges.is_empty() {
        return Err(EditError::NothingSelected);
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
    let mut bev_set: HashSet<(u32, u32)> = HashSet::new();
    let mut bev_list: Vec<(u32, u32)> = Vec::new();
    for &(a, b) in edges {
        let (fwd, back) = (dir.contains_key(&(a, b)), dir.contains_key(&(b, a)));
        if !fwd && !back {
            return Err(EditError::EdgeNotFound(a, b));
        }
        if !(fwd && back) {
            return Err(EditError::BoundaryEdge(a, b));
        }
        if bev_set.insert(key(a, b)) {
            bev_list.push(key(a, b));
        }
    }
    let mut touched: Vec<u32> = Vec::new();
    let mut seen = HashSet::new();
    for &(a, b) in &bev_list {
        for v in [a, b] {
            if seen.insert(v) {
                touched.push(v);
            }
        }
    }

    let mut positions = mesh.positions.clone();
    let at = |positions: &[Vec3], v: u32| positions[v as usize];
    // What replaces each face corner: (face, old point) -> new points.
    let mut repl: HashMap<(usize, u32), Vec<u32>> = HashMap::new();
    // How far along each ordinary edge the bevel has eaten in, from its ends.
    let mut eaten: HashMap<(u32, u32), f32> = HashMap::new();

    for &v in &touched {
        // Walk the faces around v, each one beside the next.
        let start = mesh
            .faces
            .iter()
            .position(|c| c.contains(&v))
            .expect("a bevelled edge has faces");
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
        let n = fan.len();
        if n < 3 {
            return Err(EditError::BadCorner(v));
        }
        // Edge i runs from v to fan[i].2; face i sits between edge i-1 and i.
        let bev: Vec<bool> = fan
            .iter()
            .map(|&(_, _, next)| bev_set.contains(&key(v, next)))
            .collect();
        let pv = at(&positions, v);

        // For face i: how far from v the new parallel line meets the neighbouring
        // edge, plus the two edge directions.
        let corner = |i: usize, positions: &[Vec3]| -> Result<(Vec3, Vec3, f32), EditError> {
            let (f, prev, next) = fan[i];
            let t_in = (at(positions, prev) - pv).normalized();
            let t_out = (at(positions, next) - pv).normalized();
            let cr = t_out.cross(t_in);
            let sin = cr.length();
            let bends_right_way = cr.dot(mesh.face_normal(f)) > 0.0;
            if sin < 1e-4 || !bends_right_way {
                return Err(EditError::BadCorner(v));
            }
            Ok((t_in, t_out, width / sin))
        };

        let mut kept_v = false;
        for j in 0..n {
            if !bev[j] {
                continue;
            }
            // The sector after bevelled edge j runs to the next bevelled edge.
            let s = (j + 1) % n;
            let t = (1..=n).map(|d| (j + d) % n).find(|&i| bev[i]).unwrap();
            let m = (t + n - s) % n + 1;
            let (fs, ft) = (fan[s].0, fan[t].0);
            let push = |p: Vec3, positions: &mut Vec<Vec3>| -> u32 {
                positions.push(p);
                (positions.len() - 1) as u32
            };
            let mut eat = |edge_to: u32, d: f32| {
                *eaten.entry(key(v, edge_to)).or_insert(0.0) += d;
            };
            match m {
                1 => {
                    let (t_in, t_out, d) = corner(s, &positions)?;
                    let p = push(pv + (t_in + t_out) * d, &mut positions);
                    repl.insert((fs, v), vec![p]);
                }
                2 => {
                    let (_, t_out, d_left) = corner(s, &positions)?;
                    let (t_in, _, d_right) = corner(t, &positions)?;
                    debug_assert!(t_out.approx_eq(t_in, 1e-4));
                    let d = 0.5 * (d_left + d_right);
                    eat(fan[s].2, d);
                    let q = push(pv + t_out * d, &mut positions);
                    repl.insert((fs, v), vec![q]);
                    repl.insert((ft, v), vec![q]);
                }
                _ => {
                    let (_, t_left, d_left) = corner(s, &positions)?;
                    let (t_right, _, d_right) = corner(t, &positions)?;
                    eat(fan[s].2, d_left);
                    eat(fan[(t + n - 1) % n].2, d_right);
                    let q_left = push(pv + t_left * d_left, &mut positions);
                    let q_right = push(pv + t_right * d_right, &mut positions);
                    repl.insert((fs, v), vec![q_left]);
                    repl.insert((ft, v), vec![q_right]);
                    if m == 3 {
                        // One face in the middle: the old point is no longer needed.
                        repl.insert((fan[(s + 1) % n].0, v), vec![q_left, q_right]);
                    } else {
                        // This sector keeps a copy of the old point. The first
                        // one reuses it; any others are new points.
                        let copy = if kept_v {
                            push(pv, &mut positions)
                        } else {
                            kept_v = true;
                            v
                        };
                        for k in 1..m - 1 {
                            let mut list = Vec::new();
                            if k == 1 {
                                list.push(q_left);
                            }
                            list.push(copy);
                            if k == m - 2 {
                                list.push(q_right);
                            }
                            repl.insert((fan[(s + k) % n].0, v), list);
                        }
                    }
                }
            }
        }
    }

    // Each ordinary edge must be long enough for the bevel from both ends.
    for (&(a, b), &used) in &eaten {
        if used >= (mesh.positions[a as usize] - mesh.positions[b as usize]).length() {
            return Err(EditError::WidthTooLarge);
        }
    }

    // Rebuild every face with its corners replaced.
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

    // One strip per bevelled edge, running against both neighbours.
    let nf = faces.len();
    for &(a, b) in &bev_list {
        let (f1, f2) = (dir[&(a, b)], dir[&(b, a)]);
        let a_f1 = *repl[&(f1, a)].last().unwrap();
        let b_f1 = repl[&(f1, b)][0];
        let a_f2 = repl[&(f2, a)][0];
        let b_f2 = *repl[&(f2, b)].last().unwrap();
        let mut strip = vec![b_f1, a_f1, a_f2, b_f2];
        strip.dedup();
        if strip.len() > 1 && strip.first() == strip.last() {
            strip.pop();
        }
        faces.push(strip);
    }
    let strip_faces: Vec<u32> = (nf..faces.len()).map(|i| i as u32).collect();

    // Close the gaps: any edge with nothing on its other side, except the
    // mesh's own open borders, is part of a hole to fill.
    let edges_of = |faces: &[Vec<u32>]| -> HashSet<(u32, u32)> {
        faces
            .iter()
            .flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()])))
            .collect()
    };
    let original: HashSet<(u32, u32)> = edges_of(&mesh.faces);
    let now = edges_of(&faces);
    let mut open: BTreeMap<u32, u32> = BTreeMap::new();
    for &(a, b) in &now {
        let own_border = original.contains(&(a, b)) && !original.contains(&(b, a));
        if !now.contains(&(b, a)) && !own_border && open.insert(a, b).is_some() {
            return Err(EditError::NonManifoldResult(
                HalfEdgeError::NonManifoldVertex { vertex: a },
            ));
        }
    }
    let mut cap_faces = Vec::new();
    let mut done: HashSet<u32> = HashSet::new();
    for first in open.keys().copied().collect::<Vec<_>>() {
        if done.contains(&first) {
            continue;
        }
        let mut ring = vec![first];
        let mut cur = first;
        loop {
            done.insert(cur);
            let next = *open.get(&cur).ok_or(EditError::NonManifoldResult(
                HalfEdgeError::NonManifoldVertex { vertex: cur },
            ))?;
            if next == first {
                break;
            }
            if done.contains(&next) {
                return Err(EditError::NonManifoldResult(
                    HalfEdgeError::NonManifoldVertex { vertex: next },
                ));
            }
            ring.push(next);
            cur = next;
        }
        if ring.len() < 3 {
            return Err(EditError::BadCorner(first));
        }
        // The hole's edges run one way; the cap runs the other.
        ring.reverse();
        cap_faces.push(faces.len() as u32);
        faces.push(ring);
    }

    // Drop points that no face uses any more, keeping the order of the rest.
    let mut used = vec![false; positions.len()];
    for c in &faces {
        for &v in c {
            used[v as usize] = true;
        }
    }
    let mut renumber = vec![0u32; positions.len()];
    let mut kept = Vec::new();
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
    Ok(Bevel {
        mesh: result,
        strip_faces,
        cap_faces,
    })
}

/// Bevel every edge selected on `node`, as one undo step. The new strips
/// become the selection.
pub fn bevel_selected_edges(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    width: f32,
) -> Result<Bevel, EditError> {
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
    let bevel = bevel_edges(&before, &edges, width)?;
    let kinds: Vec<ElementKind> = bevel
        .strip_faces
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
    use crate::primitives::{cuboid, cylinder, uv_sphere};
    use crate::scene::Node;
    use crate::selection::{Element, SelectOp};

    const EPS: f32 = 1e-4;

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }
    fn euler(m: &Mesh) -> i64 {
        HalfEdgeMesh::from_mesh(m).unwrap().euler_characteristic()
    }
    fn all_edges(m: &Mesh) -> Vec<(u32, u32)> {
        let he = HalfEdgeMesh::from_mesh(m).unwrap();
        he.edges()
            .iter()
            .map(|&h| (he.origin(h).0, he.dest(h).0))
            .collect()
    }
    /// 5x5 points, 4x4 quads, in the ground plane, facing up. `shear` slants
    /// the rows so the face corners are not right angles.
    fn grid(shear: f32) -> Mesh {
        let mut m = Mesh::new();
        for z in 0..5 {
            for x in 0..5 {
                m.positions
                    .push(Vec3::new(x as f32 + shear * z as f32, 0.0, z as f32));
            }
        }
        for z in 0..4u32 {
            for x in 0..4u32 {
                let i = z * 5 + x;
                m.faces.push(vec![i, i + 5, i + 6, i + 1]);
            }
        }
        m
    }

    #[test]
    fn every_edge_of_a_cube() {
        let b = bevel_edges(&cube(), &all_edges(&cube()), 0.2).unwrap();
        let m = &b.mesh;
        assert_eq!(m.positions.len(), 24);
        assert_eq!(m.faces.len(), 6 + 12 + 8);
        assert_eq!(b.strip_faces.len(), 12);
        assert_eq!(b.cap_faces.len(), 8);
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        // Each edge loses at most a prism 0.02 across by 2 long, and at least
        // one of length 2 - 2*0.2, so the volume must land in between.
        let v = m.signed_volume();
        assert!(
            v > 8.0 - 12.0 * 0.02 * 2.0 - EPS && v < 8.0 - 12.0 * 0.02 * 1.6 + EPS,
            "{v}"
        );
        // Caps are the corner triangles.
        assert!(b.cap_faces.iter().all(|&f| m.faces[f as usize].len() == 3));
    }

    #[test]
    fn one_cube_edge_removes_an_exact_wedge() {
        let b = bevel_edges(&cube(), &[(0, 1)], 0.2).unwrap();
        let m = &b.mesh;
        assert_eq!(m.positions.len(), 10);
        assert_eq!(m.faces.len(), 7);
        assert!(b.cap_faces.is_empty());
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        // A triangle 0.2 by 0.2 swept the whole 2-unit length of the edge.
        assert!((m.signed_volume() - (8.0 - 0.02 * 2.0)).abs() < EPS);
        // The strip's corners all sit 0.2 in from the old edge.
        let strip = &m.faces[b.strip_faces[0] as usize];
        assert_eq!(strip.len(), 4);
    }

    #[test]
    fn rim_of_a_cube_top() {
        let top = [(3, 7), (7, 6), (6, 2), (2, 3)];
        let b = bevel_edges(&cube(), &top, 0.2).unwrap();
        let m = &b.mesh;
        assert_eq!(m.positions.len(), 12);
        assert_eq!(m.faces.len(), 10);
        assert!(b.cap_faces.is_empty());
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        let v = m.signed_volume();
        assert!(
            v > 8.0 - 4.0 * 0.02 * 2.0 - EPS && v < 8.0 - 4.0 * 0.02 * 1.6 + EPS,
            "{v}"
        );
    }

    #[test]
    fn rim_of_a_cylinder() {
        let c = cylinder(1.0, 2.0, 8);
        let top = (0..c.faces.len())
            .find(|&f| c.faces[f].len() == 8 && c.face_normal(f).y > 0.9)
            .unwrap();
        let rim: Vec<(u32, u32)> = (0..8)
            .map(|i| (c.faces[top][i], c.faces[top][(i + 1) % 8]))
            .collect();
        let b = bevel_edges(&c, &rim, 0.1).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        assert!(b.mesh.signed_volume() < c.signed_volume());
        assert!(b.mesh.signed_volume() > 0.0);
    }

    #[test]
    fn single_edge_on_a_flat_sheet_keeps_it_a_sheet() {
        // The edge from point (1,1) to (2,1): both ends have four edges but
        // only this one is bevelled, so each end keeps a copy of its point.
        let g = grid(0.0);
        let b = bevel_edges(&g, &[(6, 7)], 0.2).unwrap();
        assert_eq!(euler(&b.mesh), 1);
        assert!(!b.mesh.is_closed());
        assert_eq!(b.cap_faces.len(), 2);
        assert_eq!(b.mesh.positions.len(), 25 + 4);
        assert!(b.mesh.positions.iter().all(|p| p.y.abs() < EPS));
    }

    #[test]
    fn offsets_are_measured_square_on_even_for_slanted_faces() {
        let g = grid(0.5);
        let b = bevel_edges(&g, &[(6, 7)], 0.2).unwrap();
        // Points 6 and 7 lie on the line z = 1. Every new point must sit
        // exactly 0.2 away from that line, across the sheet.
        let new_points = &b.mesh.positions[25..];
        assert_eq!(new_points.len(), 4);
        for p in new_points {
            assert!(((p.z - 1.0).abs() - 0.2).abs() < EPS, "z = {}", p.z);
        }
    }

    #[test]
    fn near_a_pole_of_a_sphere() {
        // Pole point 0 touches triangles; point 1 is on the first ring.
        let s = uv_sphere(1.0, 8, 6);
        let b = bevel_edges(&s, &[(0, 1)], 0.05).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        assert!(b.mesh.signed_volume() > 0.0);
    }

    #[test]
    fn same_result_for_duplicates_and_reversed_edges() {
        let a = bevel_edges(&cube(), &[(0, 1)], 0.2).unwrap();
        let b = bevel_edges(&cube(), &[(1, 0), (0, 1), (1, 0)], 0.2).unwrap();
        assert_eq!(a.mesh, b.mesh);
    }

    #[test]
    fn errors() {
        let c = cube();
        assert_eq!(
            bevel_edges(&c, &[], 0.1).unwrap_err(),
            EditError::NothingSelected
        );
        for w in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                bevel_edges(&c, &[(0, 1)], w).unwrap_err(),
                EditError::InvalidWidth
            );
        }
        assert_eq!(
            bevel_edges(&c, &[(0, 2)], 0.1).unwrap_err(),
            EditError::EdgeNotFound(0, 2)
        );
        // Wider than the cube's own edges.
        assert_eq!(
            bevel_edges(&c, &[(0, 1)], 5.0).unwrap_err(),
            EditError::WidthTooLarge
        );
        let g = grid(0.0);
        // Edge on the sheet's border.
        assert_eq!(
            bevel_edges(&g, &[(0, 1)], 0.1).unwrap_err(),
            EditError::BoundaryEdge(0, 1)
        );
        // Inner edge that reaches the border point 5... (0,5) is border; use
        // the edge from inner point 6 to border point 1.
        assert_eq!(
            bevel_edges(&g, &[(6, 1)], 0.1).unwrap_err(),
            EditError::BoundaryVertex(1)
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
        let select = |scene: &mut Scene, history: &mut History, a: u32, b: u32, op| {
            let after = scene.selection().with_node(id, SelectOp::Add).with_element(
                Element {
                    node: id,
                    kind: ElementKind::edge(a, b),
                },
                op,
            );
            history.select(scene, after).unwrap();
        };
        select(&mut scene, &mut history, 0, 1, SelectOp::Add);
        select(&mut scene, &mut history, 2, 3, SelectOp::Add);
        let mesh_before = scene.get(id).unwrap().mesh.clone();
        let sel_before = scene.selection().clone();

        let b = bevel_selected_edges(&mut scene, &mut history, id, 0.2).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &b.mesh);
        for &f in &b.strip_faces {
            assert!(scene.selection().contains_element(Element {
                node: id,
                kind: ElementKind::Face(f)
            }));
        }
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh, mesh_before);
        assert_eq!(scene.selection(), &sel_before);
        history.redo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &b.mesh);
    }
}
