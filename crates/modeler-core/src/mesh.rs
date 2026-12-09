//! Polygon mesh: a list of points plus faces that reference those points.
//!
//! Faces may have any number of corners (3 or more), because modelers work in
//! quads and n-gons and only split into triangles when it is time to draw.
//! Faces list their corners counter-clockwise when viewed from outside, which
//! is what makes "outward" mean the same thing everywhere.

use crate::math::{Mat4, Vec3};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub faces: Vec<Vec<u32>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MeshError {
    FaceTooSmall { face: usize },
    IndexOutOfRange { face: usize, index: u32 },
    RepeatedCorner { face: usize, index: u32 },
}

impl std::fmt::Display for MeshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MeshError::FaceTooSmall { face } => write!(f, "face {face} has fewer than 3 corners"),
            MeshError::IndexOutOfRange { face, index } => {
                write!(f, "face {face} refers to missing vertex {index}")
            }
            MeshError::RepeatedCorner { face, index } => {
                write!(f, "face {face} uses vertex {index} more than once")
            }
        }
    }
}

impl std::error::Error for MeshError {}

impl Mesh {
    pub fn new() -> Self {
        Self::default()
    }

    /// Check that every face is well formed. Run this after importing or
    /// after any operation that edits faces directly.
    pub fn validate(&self) -> Result<(), MeshError> {
        for (fi, face) in self.faces.iter().enumerate() {
            if face.len() < 3 {
                return Err(MeshError::FaceTooSmall { face: fi });
            }
            for (ci, &idx) in face.iter().enumerate() {
                if idx as usize >= self.positions.len() {
                    return Err(MeshError::IndexOutOfRange {
                        face: fi,
                        index: idx,
                    });
                }
                if face[..ci].contains(&idx) {
                    return Err(MeshError::RepeatedCorner {
                        face: fi,
                        index: idx,
                    });
                }
            }
        }
        Ok(())
    }

    /// Smallest box containing every point, as (min, max). None for an empty mesh.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let first = *self.positions.first()?;
        Some(
            self.positions
                .iter()
                .fold((first, first), |(lo, hi), &p| (lo.min(p), hi.max(p))),
        )
    }

    /// Split every face into triangles by fanning from its first corner.
    /// This is exact for convex faces, which is all the primitives produce.
    pub fn triangulate(&self) -> Vec<[u32; 3]> {
        let mut tris = Vec::new();
        for face in &self.faces {
            for i in 1..face.len().saturating_sub(1) {
                tris.push([face[0], face[i], face[i + 1]]);
            }
        }
        tris
    }

    /// Direction a face points (unit length), using Newell's method, which
    /// stays correct for faces with more than three corners.
    pub fn face_normal(&self, face: usize) -> Vec3 {
        let corners = &self.faces[face];
        let mut n = Vec3::ZERO;
        for i in 0..corners.len() {
            let a = self.positions[corners[i] as usize];
            let b = self.positions[corners[(i + 1) % corners.len()] as usize];
            n.x += (a.y - b.y) * (a.z + b.z);
            n.y += (a.z - b.z) * (a.x + b.x);
            n.z += (a.x - b.x) * (a.y + b.y);
        }
        n.normalized()
    }

    /// Smooth per-vertex normals: each point gets the average direction of the
    /// faces touching it, weighted by face size so big faces count for more.
    pub fn vertex_normals(&self) -> Vec<Vec3> {
        let mut sums = vec![Vec3::ZERO; self.positions.len()];
        for face in &self.faces {
            // Unnormalised Newell normal has length proportional to area.
            let mut n = Vec3::ZERO;
            for i in 0..face.len() {
                let a = self.positions[face[i] as usize];
                let b = self.positions[face[(i + 1) % face.len()] as usize];
                n.x += (a.y - b.y) * (a.z + b.z);
                n.y += (a.z - b.z) * (a.x + b.x);
                n.z += (a.x - b.x) * (a.y + b.y);
            }
            for &idx in face {
                sums[idx as usize] = sums[idx as usize] + n;
            }
        }
        sums.into_iter().map(Vec3::normalized).collect()
    }

    /// Move every point through a matrix, in place.
    pub fn transform(&mut self, m: &Mat4) {
        for p in &mut self.positions {
            *p = m.transform_point(*p);
        }
    }

    /// Number of distinct edges (an edge shared by two faces counts once).
    pub fn edge_count(&self) -> usize {
        self.edge_uses().len()
    }

    /// True when the surface has no holes: every edge is shared by exactly two
    /// faces, and those faces traverse it in opposite directions. The second
    /// condition is what proves all the faces agree on which way is outward.
    pub fn is_closed(&self) -> bool {
        let mut directed: HashMap<(u32, u32), u32> = HashMap::new();
        for face in &self.faces {
            for i in 0..face.len() {
                let key = (face[i], face[(i + 1) % face.len()]);
                *directed.entry(key).or_insert(0) += 1;
            }
        }
        directed
            .iter()
            .all(|(&(a, b), &count)| count == 1 && directed.get(&(b, a)) == Some(&1))
    }

    /// Volume enclosed by a closed mesh. Positive when faces point outward,
    /// so a negative result is a quick way to detect inside-out geometry.
    pub fn signed_volume(&self) -> f32 {
        let mut six_times = 0.0f64;
        for [a, b, c] in self.triangulate() {
            let (a, b, c) = (
                self.positions[a as usize],
                self.positions[b as usize],
                self.positions[c as usize],
            );
            six_times += a.dot(b.cross(c)) as f64;
        }
        (six_times / 6.0) as f32
    }

    fn edge_uses(&self) -> HashMap<(u32, u32), u32> {
        let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
        for face in &self.faces {
            for i in 0..face.len() {
                let (a, b) = (face[i], face[(i + 1) % face.len()]);
                let key = if a < b { (a, b) } else { (b, a) };
                *edges.entry(key).or_insert(0) += 1;
            }
        }
        edges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle() -> Mesh {
        Mesh {
            positions: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            faces: vec![vec![0, 1, 2]],
        }
    }

    #[test]
    fn counter_clockwise_triangle_faces_the_viewer() {
        assert_eq!(triangle().face_normal(0), Vec3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn validate_catches_bad_faces() {
        let mut m = triangle();
        m.faces.push(vec![0, 1]);
        assert_eq!(m.validate(), Err(MeshError::FaceTooSmall { face: 1 }));

        let mut m = triangle();
        m.faces[0] = vec![0, 1, 9];
        assert_eq!(
            m.validate(),
            Err(MeshError::IndexOutOfRange { face: 0, index: 9 })
        );

        let mut m = triangle();
        m.faces[0] = vec![0, 1, 1];
        assert_eq!(
            m.validate(),
            Err(MeshError::RepeatedCorner { face: 0, index: 1 })
        );
    }

    #[test]
    fn a_lone_triangle_is_not_closed() {
        assert!(!triangle().is_closed());
    }

    #[test]
    fn quads_triangulate_into_two() {
        let m = Mesh {
            positions: vec![Vec3::ZERO; 4],
            faces: vec![vec![0, 1, 2, 3]],
        };
        assert_eq!(m.triangulate(), vec![[0, 1, 2], [0, 2, 3]]);
    }

    #[test]
    fn empty_mesh_has_no_bounds() {
        assert_eq!(Mesh::new().bounds(), None);
    }
}
