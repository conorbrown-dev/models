//! Ready-made starting shapes. All are centred on the origin, use
//! counter-clockwise faces seen from outside, and (except the plane) are closed.

use crate::math::Vec3;
use crate::mesh::Mesh;
use std::f32::consts::PI;

/// Axis-aligned box with the given edge length on each axis.
pub fn cuboid(size: Vec3) -> Mesh {
    let h = size * 0.5;
    let p = |sx: f32, sy: f32, sz: f32| Vec3::new(h.x * sx, h.y * sy, h.z * sz);
    Mesh {
        positions: vec![
            p(-1.0, -1.0, -1.0), // 0
            p(1.0, -1.0, -1.0),  // 1
            p(1.0, 1.0, -1.0),   // 2
            p(-1.0, 1.0, -1.0),  // 3
            p(-1.0, -1.0, 1.0),  // 4
            p(1.0, -1.0, 1.0),   // 5
            p(1.0, 1.0, 1.0),    // 6
            p(-1.0, 1.0, 1.0),   // 7
        ],
        faces: vec![
            vec![0, 3, 2, 1], // back   (-z)
            vec![4, 5, 6, 7], // front  (+z)
            vec![0, 4, 7, 3], // left   (-x)
            vec![1, 2, 6, 5], // right  (+x)
            vec![0, 1, 5, 4], // bottom (-y)
            vec![3, 7, 6, 2], // top    (+y)
        ],
    }
}

/// Flat rectangle lying in the horizontal plane, facing up (+y).
pub fn plane(width: f32, depth: f32) -> Mesh {
    let (w, d) = (width * 0.5, depth * 0.5);
    Mesh {
        positions: vec![
            Vec3::new(-w, 0.0, -d),
            Vec3::new(w, 0.0, -d),
            Vec3::new(w, 0.0, d),
            Vec3::new(-w, 0.0, d),
        ],
        faces: vec![vec![0, 3, 2, 1]],
    }
}

/// Sphere built from rings of points, like lines of latitude, with a single
/// point at each pole. `segments` is how many points sit around each ring and
/// `rings` is how many bands there are from pole to pole.
pub fn uv_sphere(radius: f32, segments: u32, rings: u32) -> Mesh {
    let segments = segments.max(3);
    let rings = rings.max(2);
    let mut positions = Vec::new();

    positions.push(Vec3::new(0.0, radius, 0.0)); // top pole = index 0
    for i in 1..rings {
        let polar = PI * i as f32 / rings as f32;
        let (ring_radius, y) = (radius * polar.sin(), radius * polar.cos());
        for j in 0..segments {
            let azimuth = 2.0 * PI * j as f32 / segments as f32;
            positions.push(Vec3::new(
                ring_radius * azimuth.cos(),
                y,
                ring_radius * azimuth.sin(),
            ));
        }
    }
    positions.push(Vec3::new(0.0, -radius, 0.0));
    let bottom = (positions.len() - 1) as u32;

    // Index of point `j` (wrapping around) on ring `i`, where ring 1 is nearest the top.
    let ring_point = |i: u32, j: u32| 1 + (i - 1) * segments + (j % segments);

    let mut faces = Vec::new();
    for j in 0..segments {
        faces.push(vec![0, ring_point(1, j + 1), ring_point(1, j)]);
    }
    for i in 1..rings - 1 {
        for j in 0..segments {
            faces.push(vec![
                ring_point(i, j),
                ring_point(i, j + 1),
                ring_point(i + 1, j + 1),
                ring_point(i + 1, j),
            ]);
        }
    }
    for j in 0..segments {
        faces.push(vec![
            bottom,
            ring_point(rings - 1, j),
            ring_point(rings - 1, j + 1),
        ]);
    }

    Mesh { positions, faces }
}

/// Upright cylinder with flat end caps, as one n-gon on top and one on the bottom.
pub fn cylinder(radius: f32, height: f32, segments: u32) -> Mesh {
    let n = segments.max(3);
    let half = height * 0.5;
    let mut positions = Vec::new();
    for &y in &[-half, half] {
        for j in 0..n {
            let a = 2.0 * PI * j as f32 / n as f32;
            positions.push(Vec3::new(radius * a.cos(), y, radius * a.sin()));
        }
    }
    let (bottom, top) = (|j: u32| j % n, |j: u32| n + j % n);

    let mut faces = Vec::new();
    for j in 0..n {
        faces.push(vec![bottom(j), top(j), top(j + 1), bottom(j + 1)]);
    }
    faces.push((0..n).map(bottom).collect());
    faces.push((0..n).rev().map(top).collect());

    Mesh { positions, faces }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_solid(mesh: &Mesh, expected_volume: f32, tolerance: f32) {
        assert_eq!(mesh.validate(), Ok(()));
        assert!(
            mesh.is_closed(),
            "surface has holes or inconsistent winding"
        );
        let v = mesh.signed_volume();
        assert!(
            (v - expected_volume).abs() <= tolerance,
            "volume {v} not within {tolerance} of {expected_volume}"
        );
    }

    #[test]
    fn cuboid_is_closed_outward_and_has_the_right_volume() {
        let cube = cuboid(Vec3::new(2.0, 3.0, 4.0));
        assert_solid(&cube, 24.0, 1e-4);
        // A box has 8 corners, 12 edges, 6 faces: 8 - 12 + 6 = 2, as for any sphere-like solid.
        assert_eq!(
            cube.positions.len() + cube.faces.len() - cube.edge_count(),
            2
        );
    }

    #[test]
    fn every_cuboid_face_points_away_from_the_centre() {
        let cube = cuboid(Vec3::ONE);
        for f in 0..cube.faces.len() {
            let centre = cube.faces[f]
                .iter()
                .fold(Vec3::ZERO, |acc, &i| acc + cube.positions[i as usize])
                * 0.25;
            assert!(
                cube.face_normal(f).dot(centre) > 0.0,
                "face {f} points inward"
            );
        }
    }

    #[test]
    fn sphere_is_closed_and_close_to_the_ideal_volume() {
        let sphere = uv_sphere(1.0, 64, 32);
        // A faceted sphere sits just inside the perfect one (4/3 * pi * r^3 = 4.18879).
        assert_solid(&sphere, 4.18879, 0.1);
        assert!(sphere.signed_volume() < 4.18879);
        let euler = sphere.positions.len() + sphere.faces.len() - sphere.edge_count();
        assert_eq!(euler, 2);
    }

    #[test]
    fn cylinder_is_closed_and_close_to_the_ideal_volume() {
        let cyl = cylinder(1.0, 2.0, 64);
        assert_solid(&cyl, 2.0 * PI, 0.05);
    }

    #[test]
    fn plane_faces_up_and_is_open() {
        let p = plane(2.0, 2.0);
        assert_eq!(p.validate(), Ok(()));
        assert_eq!(p.face_normal(0), Vec3::new(0.0, 1.0, 0.0));
        assert!(!p.is_closed());
    }

    #[test]
    fn degenerate_sizes_are_clamped_not_broken() {
        assert_solid(
            &uv_sphere(1.0, 0, 0),
            uv_sphere(1.0, 3, 2).signed_volume(),
            1e-4,
        );
        assert_eq!(cylinder(1.0, 1.0, 1).validate(), Ok(()));
    }

    #[test]
    fn vertex_normals_of_a_sphere_point_outward() {
        let s = uv_sphere(2.0, 16, 8);
        for (p, n) in s.positions.iter().zip(s.vertex_normals()) {
            assert!(n.dot(p.normalized()) > 0.95);
        }
    }
}
