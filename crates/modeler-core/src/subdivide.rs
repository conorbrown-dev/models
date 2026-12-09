//! Subdivision surfaces (Catmull-Clark).
//!
//! Subdividing cuts every face into smaller quads and nudges the points so the
//! result is a smoother version of the original, the way sanding a blocky
//! shape rounds it off. A cube becomes a pillow, then a blob that looks more
//! and more like a sphere. Repeating it adds more detail each time.
//!
//! One round, in plain words:
//!
//! 1. Put a **face point** in the middle of every face.
//! 2. Put an **edge point** on every edge. On an edge shared by two faces it
//!    is pulled toward the two face points (the average of the edge's two ends
//!    and the two face points); on an open border it is just the midpoint.
//! 3. **Move every original point** toward the surrounding face points and
//!    edge middles, which rounds corners off. Points on an open border are
//!    only influenced by their two neighbours along the border, so the border
//!    stays a clean curve instead of curling inward.
//! 4. Replace each face with one quad per corner: the corner, the edge point
//!    after it, the face point, and the edge point before it.
//!
//! The faces keep their counter-clockwise order, so the outside stays outside.
//! Because every new face is a quad, one round turns a mesh of any faces into
//! an all-quad mesh.

use crate::edit::{commit_mesh_edit, EditError};
use crate::halfedge::HalfEdgeMesh;
use crate::history::History;
use crate::math::Vec3;
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use std::collections::HashMap;

/// Refuse to build meshes bigger than this many faces, so a typo such as
/// twenty levels cannot freeze the program.
const MAX_FACES: usize = 1_000_000;

/// Subdivide `levels` times. Each level multiplies the face count by roughly
/// the number of corners per face (four for an all-quad mesh).
pub fn subdivide(mesh: &Mesh, levels: u32) -> Result<Mesh, EditError> {
    if levels == 0 {
        return Err(EditError::ZeroLevels);
    }
    let mut current = mesh.clone();
    for _ in 0..levels {
        // The next round makes one quad per corner.
        let next: usize = current.faces.iter().map(Vec::len).sum();
        if next > MAX_FACES {
            return Err(EditError::TooLarge);
        }
        current = subdivide_once(&current)?;
    }
    Ok(current)
}

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

fn subdivide_once(mesh: &Mesh) -> Result<Mesh, EditError> {
    HalfEdgeMesh::from_mesh(mesh).map_err(EditError::BadMesh)?;
    let nv = mesh.positions.len();
    let nf = mesh.faces.len();
    let at = |v: u32| mesh.positions[v as usize];

    // Step 1: a point in the middle of every face.
    let face_points: Vec<Vec3> = mesh
        .faces
        .iter()
        .map(|c| {
            let mut sum = Vec3::ZERO;
            for &v in c {
                sum = sum + at(v);
            }
            sum * (1.0 / c.len() as f32)
        })
        .collect();

    // Which faces touch each edge. Edges are numbered in order of first use.
    let mut edge_index: HashMap<(u32, u32), usize> = HashMap::new();
    let mut edges: Vec<(u32, u32)> = Vec::new();
    let mut edge_faces: Vec<Vec<usize>> = Vec::new();
    for (fi, c) in mesh.faces.iter().enumerate() {
        for i in 0..c.len() {
            let k = key(c[i], c[(i + 1) % c.len()]);
            let ei = *edge_index.entry(k).or_insert_with(|| {
                edges.push(k);
                edge_faces.push(Vec::new());
                edges.len() - 1
            });
            edge_faces[ei].push(fi);
        }
    }

    // Step 2: a point on every edge.
    let edge_points: Vec<Vec3> = edges
        .iter()
        .zip(&edge_faces)
        .map(|(&(a, b), faces)| {
            let ends = at(a) + at(b);
            if faces.len() == 2 {
                (ends + face_points[faces[0]] + face_points[faces[1]]) * 0.25
            } else {
                ends * 0.5
            }
        })
        .collect();

    // Step 3: gather what surrounds each original point.
    #[derive(Default)]
    struct Around {
        face_sum: Vec3,
        faces: u32,
        mid_sum: Vec3,
        edges: u32,
        border_neighbours: Vec<u32>,
    }
    let mut around: Vec<Around> = (0..nv).map(|_| Around::default()).collect();
    for (fi, c) in mesh.faces.iter().enumerate() {
        for &v in c {
            let a = &mut around[v as usize];
            a.face_sum = a.face_sum + face_points[fi];
            a.faces += 1;
        }
    }
    for (&(a, b), faces) in edges.iter().zip(&edge_faces) {
        let mid = (at(a) + at(b)) * 0.5;
        for (v, other) in [(a, b), (b, a)] {
            let r = &mut around[v as usize];
            r.mid_sum = r.mid_sum + mid;
            r.edges += 1;
            if faces.len() == 1 {
                r.border_neighbours.push(other);
            }
        }
    }

    let mut positions: Vec<Vec3> = Vec::with_capacity(nv + nf + edges.len());
    for (v, r) in around.iter().enumerate() {
        let p = mesh.positions[v];
        positions.push(if r.edges == 0 {
            // Not used by any face: leave it alone.
            p
        } else if r.border_neighbours.len() == 2 {
            // On an open border: mostly stay, lean toward the two neighbours
            // along the border.
            let (a, b) = (at(r.border_neighbours[0]), at(r.border_neighbours[1]));
            (p * 6.0 + a + b) * 0.125
        } else {
            // Inside the surface with `n` faces around it: blend the average
            // face point, the average edge middle, and the old position. The
            // fewer the faces, the harder the corner is pulled in.
            let n = r.faces as f32;
            let avg_face = r.face_sum * (1.0 / n);
            let avg_mid = r.mid_sum * (1.0 / r.edges as f32);
            (avg_face + avg_mid * 2.0 + p * (n - 3.0)) * (1.0 / n)
        });
    }
    positions.extend(face_points);
    positions.extend(edge_points);

    // Step 4: one quad per corner of every old face.
    let edge_point = |a: u32, b: u32| (nv + nf + edge_index[&key(a, b)]) as u32;
    let mut faces = Vec::with_capacity(mesh.faces.iter().map(Vec::len).sum());
    for (fi, c) in mesh.faces.iter().enumerate() {
        let m = c.len();
        for i in 0..m {
            let (prev, v, next) = (c[(i + m - 1) % m], c[i], c[(i + 1) % m]);
            faces.push(vec![
                v,
                edge_point(v, next),
                (nv + fi) as u32,
                edge_point(prev, v),
            ]);
        }
    }
    Ok(Mesh { positions, faces })
}

/// Subdivide `node`'s mesh as one undo step. Selected points, edges and faces
/// are dropped, since their numbers no longer mean the same thing.
pub fn subdivide_node(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    levels: u32,
) -> Result<(), EditError> {
    let before = scene
        .get(node)
        .ok_or(EditError::Scene(SceneError::NoSuchNode(node)))?
        .mesh
        .clone()
        .ok_or(EditError::Scene(SceneError::NoMesh(node)))?;
    let after = subdivide(&before, levels)?;
    commit_mesh_edit(scene, history, node, before, after, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Command;
    use crate::primitives::{cuboid, cylinder, plane, uv_sphere};
    use crate::scene::Node;

    const EPS: f32 = 1e-4;

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }
    fn euler(m: &Mesh) -> i64 {
        HalfEdgeMesh::from_mesh(m).unwrap().euler_characteristic()
    }
    fn near(a: Vec3, b: Vec3) -> bool {
        (a.x - b.x).abs() < EPS && (a.y - b.y).abs() < EPS && (a.z - b.z).abs() < EPS
    }

    #[test]
    fn cube_counts() {
        let m = subdivide(&cube(), 1).unwrap();
        // 8 corners + 6 face points + 12 edge points.
        assert_eq!(m.positions.len(), 26);
        assert_eq!(m.faces.len(), 24);
        assert!(m.faces.iter().all(|f| f.len() == 4));
        assert!(m.is_closed());
        assert_eq!(euler(&m), 2);
    }

    #[test]
    fn cube_points_land_where_the_recipe_says() {
        let m = subdivide(&cube(), 1).unwrap();
        // Corner (1,1,1) is pulled in to five ninths of the way out.
        let c = 5.0 / 9.0;
        assert!(near(m.positions[6], Vec3::new(c, c, c)));
        // Face points are the face centres: the first face is the back (-z).
        assert!(near(m.positions[8], Vec3::new(0.0, 0.0, -1.0)));
        // Every edge point sits at (0.75, 0.75, 0) or an equivalent spot:
        // two coordinates of size three quarters, one zero.
        for p in &m.positions[14..] {
            let mut a = [p.x.abs(), p.y.abs(), p.z.abs()];
            a.sort_by(|x, y| x.partial_cmp(y).unwrap());
            assert!(a[0].abs() < EPS && (a[1] - 0.75).abs() < EPS && (a[2] - 0.75).abs() < EPS);
        }
    }

    #[test]
    fn stays_centred_and_keeps_the_outside_outside() {
        let m = subdivide(&cube(), 1).unwrap();
        let mut sum = Vec3::ZERO;
        for p in &m.positions {
            sum = sum + *p;
        }
        assert!(near(sum, Vec3::ZERO));
        // Positive volume means the faces still point outward; smoothing
        // shrinks the cube but does not turn it inside out.
        let v = m.signed_volume();
        assert!(v > 0.0 && v < 8.0, "volume {v}");
    }

    #[test]
    fn repeated_levels() {
        let m = subdivide(&cube(), 2).unwrap();
        assert_eq!(m.faces.len(), 96);
        assert!(m.is_closed());
        assert_eq!(euler(&m), 2);
        assert_eq!(subdivide(&subdivide(&cube(), 1).unwrap(), 1).unwrap(), m);
        // Each round shrinks the cube a little less than the one before, as
        // it settles toward a smooth blob (about 2.6 for this cube).
        let v: Vec<f32> = (1..=3)
            .map(|l| subdivide(&cube(), l).unwrap().signed_volume())
            .collect();
        assert!(v[0] > v[1] && v[1] > v[2] && v[2] > 2.0);
        assert!(v[0] - v[1] > v[1] - v[2]);
    }

    #[test]
    fn open_border_stays_a_clean_edge() {
        let m = subdivide(&plane(2.0, 2.0), 1).unwrap();
        assert_eq!(m.positions.len(), 9);
        assert_eq!(m.faces.len(), 4);
        assert_eq!(euler(&m), 1);
        assert!(!m.is_closed());
        // A flat sheet stays flat.
        assert!(m.positions.iter().all(|p| p.y.abs() < EPS));
        // The corner keeps six parts of itself and takes one part from each
        // of its two neighbours along the border, so (-1,-1) moves to
        // (-0.75,-0.75): a little inward, not collapsing.
        assert!(near(m.positions[0], Vec3::new(-0.75, 0.0, -0.75)));
        // Middle of a border edge stays put.
        assert!(m.positions[5..]
            .iter()
            .any(|p| near(*p, Vec3::new(0.0, 0.0, -1.0))));
    }

    #[test]
    fn triangles_become_quads() {
        let t = Mesh {
            positions: vec![
                Vec3::ZERO,
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 0.0, 1.0),
            ],
            faces: vec![vec![0, 2, 1]],
        };
        let m = subdivide(&t, 1).unwrap();
        assert_eq!(m.faces.len(), 3);
        assert!(m.faces.iter().all(|f| f.len() == 4));
        assert_eq!(euler(&m), 1);
    }

    #[test]
    fn curved_shapes_stay_valid() {
        for m in [cylinder(1.0, 2.0, 8), uv_sphere(1.0, 8, 6)] {
            let s = subdivide(&m, 1).unwrap();
            assert!(s.is_closed());
            assert_eq!(euler(&s), 2);
            assert!(s.signed_volume() > 0.0);
        }
    }

    #[test]
    fn unused_points_are_left_alone() {
        let mut m = cube();
        m.positions.push(Vec3::new(5.0, 5.0, 5.0));
        let s = subdivide(&m, 1).unwrap();
        assert!(near(s.positions[8], Vec3::new(5.0, 5.0, 5.0)));
    }

    #[test]
    fn errors() {
        assert_eq!(subdivide(&cube(), 0).unwrap_err(), EditError::ZeroLevels);
        assert_eq!(subdivide(&cube(), 20).unwrap_err(), EditError::TooLarge);
        let bad = Mesh {
            positions: vec![Vec3::ZERO],
            faces: vec![vec![0, 1, 2]],
        };
        assert!(matches!(subdivide(&bad, 1), Err(EditError::BadMesh(_))));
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
        let before = scene.get(id).unwrap().mesh.clone();
        subdivide_node(&mut scene, &mut history, id, 1).unwrap();
        assert_eq!(
            scene.get(id).unwrap().mesh.as_ref().unwrap().faces.len(),
            24
        );
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh, before);
        history.redo(&mut scene).unwrap();
        assert_eq!(
            scene.get(id).unwrap().mesh.as_ref().unwrap().faces.len(),
            24
        );
        assert_eq!(
            subdivide_node(&mut scene, &mut history, id, 0).unwrap_err(),
            EditError::ZeroLevels
        );
    }
}
