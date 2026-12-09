//! Half-edge mesh: a mesh that remembers who touches whom.
//!
//! A plain [`Mesh`] is a list of points and a list of faces. To ask "which
//! faces share this edge?" or "what surrounds this point?" you would have to
//! scan every face. Operations like extrude, bevel, loop cut and subdivision
//! ask those questions constantly, so this structure stores the answers.
//!
//! Every edge of every face is split into two one-way arrows, one for each
//! side. Each arrow, a *half-edge*, records four things:
//!
//! - **origin**: the point it starts from (it points at the origin of the
//!   next arrow around the same face)
//! - **next** and **prev**: the arrows after and before it, going around its
//!   own face
//! - **twin**: its opposite number, the arrow running the other way along the
//!   same edge on the neighbouring face. It is `None` on an open edge, where
//!   there is no neighbouring face
//! - **face**: the face it belongs to
//!
//! Following those links answers every adjacency question in a few steps.
//!
//! Converting from a [`Mesh`] and back is exact: points and faces come back
//! in the same order, with each face starting at the same corner.

use crate::math::Vec3;
use crate::mesh::{Mesh, MeshError};
use std::collections::HashMap;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u32);
        impl $name {
            fn ix(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(
    /// Names a point. Distinct from [`HalfEdgeId`] and [`FaceId`] so the three
    /// kinds of index cannot be mixed up by accident.
    VertexId
);
id_type!(
    /// Names one one-way arrow along an edge.
    HalfEdgeId
);
id_type!(
    /// Names a face.
    FaceId
);

#[derive(Clone, Debug, PartialEq)]
struct Vertex {
    position: Vec3,
    /// Some arrow that starts here. `None` for a point no face uses.
    half_edge: Option<HalfEdgeId>,
}

#[derive(Clone, Debug, PartialEq)]
struct HalfEdge {
    origin: VertexId,
    next: HalfEdgeId,
    prev: HalfEdgeId,
    twin: Option<HalfEdgeId>,
    face: FaceId,
}

#[derive(Clone, Debug, PartialEq)]
struct Face {
    /// The arrow leaving the face's first corner.
    half_edge: HalfEdgeId,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HalfEdgeError {
    /// The source mesh is malformed (see [`Mesh::validate`]).
    InvalidMesh(MeshError),
    /// Two faces run the same way along one edge. Either their winding
    /// disagrees (one is flipped) or more than two faces share the edge.
    NonManifoldEdge { from: u32, to: u32 },
    /// Faces meet at a point without being connected around it, like two
    /// cones touching tip to tip.
    NonManifoldVertex { vertex: u32 },
}

impl std::fmt::Display for HalfEdgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HalfEdgeError::InvalidMesh(e) => write!(f, "invalid mesh: {e}"),
            HalfEdgeError::NonManifoldEdge { from, to } => write!(
                f,
                "edge {from}-{to} is used in the same direction by two faces \
                 (inconsistent winding, or more than two faces on one edge)"
            ),
            HalfEdgeError::NonManifoldVertex { vertex } => write!(
                f,
                "faces meet at vertex {vertex} without being connected around it"
            ),
        }
    }
}

impl std::error::Error for HalfEdgeError {}

impl From<MeshError> for HalfEdgeError {
    fn from(e: MeshError) -> Self {
        HalfEdgeError::InvalidMesh(e)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HalfEdgeMesh {
    vertices: Vec<Vertex>,
    half_edges: Vec<HalfEdge>,
    faces: Vec<Face>,
}

impl HalfEdgeMesh {
    /// Build the adjacency structure for a mesh.
    ///
    /// Fails if the mesh is malformed, if two faces disagree about which way
    /// round a shared edge goes, or if faces touch at a single point.
    pub fn from_mesh(mesh: &Mesh) -> Result<Self, HalfEdgeError> {
        mesh.validate()?;
        let mut out = HalfEdgeMesh {
            vertices: mesh
                .positions
                .iter()
                .map(|&position| Vertex {
                    position,
                    half_edge: None,
                })
                .collect(),
            half_edges: Vec::with_capacity(mesh.faces.iter().map(Vec::len).sum()),
            faces: Vec::with_capacity(mesh.faces.len()),
        };

        // Remember each arrow by the (start, end) pair of points it joins, so
        // twins can be found afterwards: the twin of a->b is b->a.
        let mut by_ends: HashMap<(u32, u32), HalfEdgeId> = HashMap::new();

        for (face_index, corners) in mesh.faces.iter().enumerate() {
            let face = FaceId(face_index as u32);
            let first = HalfEdgeId(out.half_edges.len() as u32);
            let n = corners.len() as u32;
            for (k, &origin) in corners.iter().enumerate() {
                let id = HalfEdgeId(first.0 + k as u32);
                let end = corners[(k + 1) % corners.len()];
                if by_ends.insert((origin, end), id).is_some() {
                    return Err(HalfEdgeError::NonManifoldEdge {
                        from: origin,
                        to: end,
                    });
                }
                out.half_edges.push(HalfEdge {
                    origin: VertexId(origin),
                    next: HalfEdgeId(first.0 + (k as u32 + 1) % n),
                    prev: HalfEdgeId(first.0 + (k as u32 + n - 1) % n),
                    twin: None,
                    face,
                });
                let vertex = &mut out.vertices[origin as usize];
                vertex.half_edge.get_or_insert(id);
            }
            out.faces.push(Face { half_edge: first });
        }

        for (&(a, b), &id) in &by_ends {
            out.half_edges[id.ix()].twin = by_ends.get(&(b, a)).copied();
        }

        // Every arrow leaving a point must be reachable by walking around
        // that point; otherwise the faces there are not one connected fan.
        let mut leaving = vec![0usize; out.vertices.len()];
        for he in &out.half_edges {
            leaving[he.origin.ix()] += 1;
        }
        for (i, count) in leaving.iter().enumerate() {
            if *count != out.outgoing(VertexId(i as u32)).len() {
                return Err(HalfEdgeError::NonManifoldVertex { vertex: i as u32 });
            }
        }
        Ok(out)
    }

    /// Back to a plain mesh: same points, same faces, same order.
    pub fn to_mesh(&self) -> Mesh {
        Mesh {
            positions: self.vertices.iter().map(|v| v.position).collect(),
            faces: (0..self.faces.len() as u32)
                .map(|f| self.face_vertices(FaceId(f)).iter().map(|v| v.0).collect())
                .collect(),
        }
    }

    // ---- counting ---------------------------------------------------------

    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn half_edge_count(&self) -> usize {
        self.half_edges.len()
    }

    /// Number of distinct edges: a shared edge counts once, an open edge once.
    pub fn edge_count(&self) -> usize {
        self.half_edges
            .iter()
            .enumerate()
            .filter(|(i, he)| he.twin.is_none_or(|t| (*i as u32) < t.0))
            .count()
    }

    /// Points minus edges plus faces. A closed surface with no holes through
    /// it (a cube, a sphere) always gives 2, which makes this a handy sanity
    /// check after editing.
    pub fn euler_characteristic(&self) -> i64 {
        // Points no face uses do not belong to the surface.
        let used = self
            .vertices
            .iter()
            .filter(|v| v.half_edge.is_some())
            .count();
        used as i64 - self.edge_count() as i64 + self.face_count() as i64
    }

    /// True when every edge has a face on both sides.
    pub fn is_closed(&self) -> bool {
        !self.half_edges.is_empty() && self.half_edges.iter().all(|h| h.twin.is_some())
    }

    // ---- stepping around --------------------------------------------------

    pub fn position(&self, v: VertexId) -> Vec3 {
        self.vertices[v.ix()].position
    }

    pub fn set_position(&mut self, v: VertexId, position: Vec3) {
        self.vertices[v.ix()].position = position;
    }

    pub fn origin(&self, h: HalfEdgeId) -> VertexId {
        self.half_edges[h.ix()].origin
    }

    /// The point this arrow leads to.
    pub fn dest(&self, h: HalfEdgeId) -> VertexId {
        self.origin(self.next(h))
    }

    pub fn next(&self, h: HalfEdgeId) -> HalfEdgeId {
        self.half_edges[h.ix()].next
    }

    pub fn prev(&self, h: HalfEdgeId) -> HalfEdgeId {
        self.half_edges[h.ix()].prev
    }

    pub fn twin(&self, h: HalfEdgeId) -> Option<HalfEdgeId> {
        self.half_edges[h.ix()].twin
    }

    pub fn face_of(&self, h: HalfEdgeId) -> FaceId {
        self.half_edges[h.ix()].face
    }

    /// True if there is no face on the other side of this arrow's edge.
    pub fn is_boundary(&self, h: HalfEdgeId) -> bool {
        self.twin(h).is_none()
    }

    /// One arrow leaving the face's first corner.
    pub fn face_half_edge(&self, f: FaceId) -> HalfEdgeId {
        self.faces[f.ix()].half_edge
    }

    /// The arrows around a face, starting at its first corner.
    pub fn face_half_edges(&self, f: FaceId) -> Vec<HalfEdgeId> {
        let start = self.face_half_edge(f);
        let mut out = vec![start];
        let mut h = self.next(start);
        while h != start {
            out.push(h);
            h = self.next(h);
        }
        out
    }

    /// The corners of a face in order.
    pub fn face_vertices(&self, f: FaceId) -> Vec<VertexId> {
        self.face_half_edges(f)
            .into_iter()
            .map(|h| self.origin(h))
            .collect()
    }

    /// Faces sharing an edge with this one.
    pub fn face_neighbors(&self, f: FaceId) -> Vec<FaceId> {
        self.face_half_edges(f)
            .into_iter()
            .filter_map(|h| self.twin(h))
            .map(|t| self.face_of(t))
            .collect()
    }

    /// Every arrow that starts at this point, found by walking around it.
    /// Works at the rim of an open mesh too: the walk runs out of faces in
    /// one direction, then continues the other way from where it began.
    pub fn outgoing(&self, v: VertexId) -> Vec<HalfEdgeId> {
        let Some(start) = self.vertices[v.ix()].half_edge else {
            return Vec::new();
        };
        let mut out = vec![start];
        // One way round: the arrow arriving here on this face has a twin
        // that leaves here on the next face over.
        let mut h = start;
        loop {
            match self.twin(self.prev(h)) {
                Some(n) if n == start => return out,
                Some(n) => {
                    out.push(n);
                    h = n;
                }
                None => break,
            }
            if out.len() > self.half_edges.len() {
                break; // corrupt structure; never loop forever
            }
        }
        // Other way round, to pick up what lies past the rim.
        let mut h = start;
        while let Some(t) = self.twin(h) {
            let n = self.next(t);
            out.push(n);
            h = n;
            if out.len() > self.half_edges.len() {
                break;
            }
        }
        out
    }

    /// The points joined to this one by an edge.
    pub fn vertex_neighbors(&self, v: VertexId) -> Vec<VertexId> {
        let mut out: Vec<VertexId> = self.outgoing(v).into_iter().map(|h| self.dest(h)).collect();
        // At the rim of an open mesh the last edge arrives rather than leaves.
        for h in self.outgoing(v) {
            let p = self.prev(h);
            if self.twin(p).is_none() {
                out.push(self.origin(p));
            }
        }
        out
    }

    /// The faces around a point.
    pub fn vertex_faces(&self, v: VertexId) -> Vec<FaceId> {
        self.outgoing(v)
            .into_iter()
            .map(|h| self.face_of(h))
            .collect()
    }

    /// One arrow per distinct edge (the one with the lower id when both exist).
    pub fn edges(&self) -> Vec<HalfEdgeId> {
        (0..self.half_edges.len() as u32)
            .map(HalfEdgeId)
            .filter(|&h| self.twin(h).is_none_or(|t| h.0 < t.0))
            .collect()
    }

    /// Check that all the links agree with each other. Editing code should
    /// call this in its tests: a half-edge bug is silent until something
    /// walks into the broken link much later.
    pub fn validate(&self) -> Result<(), String> {
        for (i, he) in self.half_edges.iter().enumerate() {
            let h = HalfEdgeId(i as u32);
            if self.half_edges.get(he.next.ix()).is_none()
                || self.half_edges.get(he.prev.ix()).is_none()
            {
                return Err(format!("half-edge {i}: next or prev out of range"));
            }
            if self.prev(he.next) != h || self.next(he.prev) != h {
                return Err(format!("half-edge {i}: next/prev are not inverses"));
            }
            if self.face_of(he.next) != he.face {
                return Err(format!("half-edge {i}: next is on a different face"));
            }
            if let Some(t) = he.twin {
                if self.twin(t) != Some(h) {
                    return Err(format!("half-edge {i}: twin does not point back"));
                }
                if self.origin(t) != self.dest(h) || self.dest(t) != he.origin {
                    return Err(format!("half-edge {i}: twin joins different points"));
                }
                if self.face_of(t) == he.face {
                    return Err(format!("half-edge {i}: twin is on the same face"));
                }
            }
            if self.vertices.get(he.origin.ix()).is_none() {
                return Err(format!("half-edge {i}: origin out of range"));
            }
        }
        for (i, face) in self.faces.iter().enumerate() {
            let f = FaceId(i as u32);
            if self.face_of(face.half_edge) != f {
                return Err(format!("face {i}: its arrow belongs to another face"));
            }
        }
        for (i, v) in self.vertices.iter().enumerate() {
            if let Some(h) = v.half_edge {
                if self.origin(h) != VertexId(i as u32) {
                    return Err(format!("vertex {i}: its arrow starts elsewhere"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives;

    fn all_primitives() -> Vec<(&'static str, Mesh)> {
        vec![
            ("cuboid", primitives::cuboid(Vec3::new(1.0, 2.0, 3.0))),
            ("plane", primitives::plane(2.0, 2.0)),
            ("sphere", primitives::uv_sphere(1.0, 12, 6)),
            ("cylinder", primitives::cylinder(1.0, 2.0, 10)),
        ]
    }

    /// Four squares in a 2x2 block, so there is one point in the middle (all
    /// round faces), four on the rim's sides and four rim corners.
    ///
    /// ```text
    ///  6---7---8
    ///  | 2 | 3 |
    ///  3---4---5
    ///  | 0 | 1 |
    ///  0---1---2
    /// ```
    fn grid() -> Mesh {
        let mut positions = Vec::new();
        for y in 0..3 {
            for x in 0..3 {
                positions.push(Vec3::new(x as f32, 0.0, -(y as f32)));
            }
        }
        let quad = |a: u32, b: u32, c: u32, d: u32| vec![a, b, c, d];
        Mesh {
            positions,
            faces: vec![
                quad(0, 1, 4, 3),
                quad(1, 2, 5, 4),
                quad(3, 4, 7, 6),
                quad(4, 5, 8, 7),
            ],
        }
    }

    fn sorted(mut v: Vec<VertexId>) -> Vec<u32> {
        v.sort();
        v.dedup();
        v.into_iter().map(|v| v.0).collect()
    }

    #[test]
    fn converting_back_gives_exactly_the_original_mesh() {
        for (name, mesh) in all_primitives().into_iter().chain([("grid", grid())]) {
            let he = HalfEdgeMesh::from_mesh(&mesh).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(he.to_mesh(), mesh, "{name} did not round-trip");
            he.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    #[test]
    fn counts_agree_with_the_plain_mesh() {
        for (name, mesh) in all_primitives() {
            let he = HalfEdgeMesh::from_mesh(&mesh).unwrap();
            assert_eq!(he.edge_count(), mesh.edge_count(), "{name} edges");
            assert_eq!(he.face_count(), mesh.faces.len(), "{name} faces");
            assert_eq!(he.vertex_count(), mesh.positions.len(), "{name} points");
            assert_eq!(he.is_closed(), mesh.is_closed(), "{name} closed");
        }
    }

    #[test]
    fn closed_solids_satisfy_eulers_rule() {
        // points - edges + faces = 2 for any closed surface without holes
        // through it. A wrong adjacency structure almost never gets this right.
        for (name, mesh) in all_primitives() {
            let he = HalfEdgeMesh::from_mesh(&mesh).unwrap();
            if he.is_closed() {
                assert_eq!(he.euler_characteristic(), 2, "{name}");
            }
        }
        // An open sheet (one disc-like piece) gives 1.
        assert_eq!(
            HalfEdgeMesh::from_mesh(&grid())
                .unwrap()
                .euler_characteristic(),
            1
        );
    }

    #[test]
    fn a_cube_corner_touches_three_faces_and_three_neighbours() {
        let he = HalfEdgeMesh::from_mesh(&primitives::cuboid(Vec3::ONE)).unwrap();
        for v in 0..8 {
            let v = VertexId(v);
            assert_eq!(he.vertex_faces(v).len(), 3);
            assert_eq!(sorted(he.vertex_neighbors(v)).len(), 3);
        }
    }

    #[test]
    fn every_cube_face_has_four_neighbours() {
        let he = HalfEdgeMesh::from_mesh(&primitives::cuboid(Vec3::ONE)).unwrap();
        for f in 0..6 {
            let mut n: Vec<u32> = he.face_neighbors(FaceId(f)).iter().map(|f| f.0).collect();
            n.sort();
            n.dedup();
            assert_eq!(n.len(), 4);
            assert!(!n.contains(&f));
        }
    }

    #[test]
    fn walking_round_a_middle_point_finds_everything_around_it() {
        let he = HalfEdgeMesh::from_mesh(&grid()).unwrap();
        let centre = VertexId(4);
        assert_eq!(he.outgoing(centre).len(), 4);
        assert_eq!(sorted(he.vertex_neighbors(centre)), vec![1, 3, 5, 7]);
        let mut faces: Vec<u32> = he.vertex_faces(centre).iter().map(|f| f.0).collect();
        faces.sort();
        assert_eq!(faces, vec![0, 1, 2, 3]);
    }

    #[test]
    fn walking_round_a_rim_point_works_from_either_end_of_the_rim() {
        let he = HalfEdgeMesh::from_mesh(&grid()).unwrap();
        // Side of the rim: three neighbours, two faces.
        assert_eq!(sorted(he.vertex_neighbors(VertexId(1))), vec![0, 2, 4]);
        assert_eq!(he.vertex_faces(VertexId(1)).len(), 2);
        // Corner: two neighbours, one face.
        assert_eq!(sorted(he.vertex_neighbors(VertexId(0))), vec![1, 3]);
        assert_eq!(he.vertex_faces(VertexId(0)).len(), 1);
        // Every rim point, checked exactly: side points touch 3 neighbours and
        // 2 faces, corners touch 2 neighbours and 1 face.
        for (v, neighbours, faces) in [
            (0, 2, 1),
            (1, 3, 2),
            (2, 2, 1),
            (3, 3, 2),
            (5, 3, 2),
            (6, 2, 1),
            (7, 3, 2),
            (8, 2, 1),
        ] {
            let v = VertexId(v);
            assert_eq!(
                sorted(he.vertex_neighbors(v)).len(),
                neighbours,
                "point {}",
                v.0
            );
            assert_eq!(he.vertex_faces(v).len(), faces, "point {}", v.0);
        }
    }

    #[test]
    fn open_edges_are_the_rim_only() {
        let he = HalfEdgeMesh::from_mesh(&grid()).unwrap();
        let open = (0..he.half_edge_count() as u32)
            .map(HalfEdgeId)
            .filter(|&h| he.is_boundary(h))
            .count();
        assert_eq!(open, 8); // 2 squares along each of the 4 sides
        assert!(!he.is_closed());
        assert_eq!(he.edges().len(), he.edge_count());
    }

    #[test]
    fn a_point_no_face_uses_survives_the_round_trip() {
        let mut mesh = primitives::plane(1.0, 1.0);
        mesh.positions.push(Vec3::new(5.0, 5.0, 5.0));
        let he = HalfEdgeMesh::from_mesh(&mesh).unwrap();
        assert!(he.outgoing(VertexId(4)).is_empty());
        assert_eq!(he.to_mesh(), mesh);
        assert_eq!(he.euler_characteristic(), 1); // the stray point is ignored
    }

    #[test]
    fn moving_a_point_shows_up_in_the_converted_mesh() {
        let mut he = HalfEdgeMesh::from_mesh(&primitives::cuboid(Vec3::ONE)).unwrap();
        he.set_position(VertexId(0), Vec3::new(9.0, 9.0, 9.0));
        assert_eq!(he.to_mesh().positions[0], Vec3::new(9.0, 9.0, 9.0));
    }

    #[test]
    fn a_flipped_neighbour_is_rejected() {
        // The second triangle runs a->b the same way the first does.
        let mesh = Mesh {
            positions: vec![
                Vec3::ZERO,
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 1.0, 0.0),
            ],
            faces: vec![vec![0, 1, 2], vec![0, 1, 3]],
        };
        assert_eq!(
            HalfEdgeMesh::from_mesh(&mesh),
            Err(HalfEdgeError::NonManifoldEdge { from: 0, to: 1 })
        );
    }

    #[test]
    fn two_triangles_touching_at_one_point_are_rejected() {
        let p = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        let mesh = Mesh {
            positions: vec![
                p(0.0, 0.0),
                p(1.0, 0.0),
                p(0.0, 1.0),
                p(-1.0, 0.0),
                p(0.0, -1.0),
            ],
            // Share only point 0, and the two faces are not joined by any edge.
            faces: vec![vec![0, 1, 2], vec![0, 3, 4]],
        };
        assert_eq!(
            HalfEdgeMesh::from_mesh(&mesh),
            Err(HalfEdgeError::NonManifoldVertex { vertex: 0 })
        );
    }

    #[test]
    fn a_malformed_mesh_is_reported_as_such() {
        let mesh = Mesh {
            positions: vec![Vec3::ZERO, Vec3::ONE],
            faces: vec![vec![0, 1, 7]],
        };
        assert!(matches!(
            HalfEdgeMesh::from_mesh(&mesh),
            Err(HalfEdgeError::InvalidMesh(
                MeshError::IndexOutOfRange { .. }
            ))
        ));
    }

    #[test]
    fn validate_notices_a_broken_link() {
        let mut he = HalfEdgeMesh::from_mesh(&primitives::cuboid(Vec3::ONE)).unwrap();
        he.validate().unwrap();
        // Point one arrow's twin at the wrong partner.
        let a = HalfEdgeId(0);
        let wrong = HalfEdgeId(5);
        he.half_edges[a.ix()].twin = Some(wrong);
        assert!(he.validate().is_err());
    }

    #[test]
    fn a_quad_and_a_triangle_can_share_an_edge() {
        // Faces of different sizes are fine: this is why the mesh is not
        // restricted to triangles.
        let p = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        let mesh = Mesh {
            positions: vec![
                p(0.0, 0.0),
                p(1.0, 0.0),
                p(1.0, 1.0),
                p(0.0, 1.0),
                p(2.0, 0.5),
            ],
            faces: vec![vec![0, 1, 2, 3], vec![1, 4, 2]],
        };
        let he = HalfEdgeMesh::from_mesh(&mesh).unwrap();
        he.validate().unwrap();
        assert_eq!(he.face_neighbors(FaceId(0)), vec![FaceId(1)]);
        assert_eq!(he.face_neighbors(FaceId(1)), vec![FaceId(0)]);
        assert_eq!(he.to_mesh(), mesh);
    }
}
