//! The on-screen handles for moving, rotating and scaling: their shape, how
//! to tell which one the mouse is over, and how a mouse drag turns into a
//! number (a distance, an angle or a stretch factor).
//!
//! Nothing here touches the scene; [`crate::transform_tool`] uses these
//! pieces to actually change things.

use crate::math::{Mat4, Vec3};
use crate::picking::Ray;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub const ALL: [Axis; 3] = [Axis::X, Axis::Y, Axis::Z];

    /// The direction of the axis in world space.
    pub fn direction(self) -> Vec3 {
        match self {
            Axis::X => Vec3::new(1.0, 0.0, 0.0),
            Axis::Y => Vec3::new(0.0, 1.0, 0.0),
            Axis::Z => Vec3::new(0.0, 0.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GizmoKind {
    Move,
    Rotate,
    Scale,
}

/// One part of the gizmo that can be grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Handle {
    Axis(Axis),
    /// The small square in the middle of the scale gizmo: stretches evenly
    /// along all three axes.
    Uniform,
}

/// A line to draw for the gizmo, in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GizmoLine {
    pub a: Vec3,
    pub b: Vec3,
    pub handle: Handle,
    /// How thick to draw it, in screen pixels.
    pub width_px: f32,
}

/// Where the gizmo sits and how big it is (in world units; the caller picks
/// the size so the gizmo looks the same size on screen at any distance).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gizmo {
    pub pivot: Vec3,
    pub size: f32,
}

const RING_SEGMENTS: usize = 64;

/// The two directions at right angles to `axis`, used to draw its ring.
fn ring_basis(axis: Axis) -> (Vec3, Vec3) {
    match axis {
        Axis::X => (Axis::Y.direction(), Axis::Z.direction()),
        Axis::Y => (Axis::Z.direction(), Axis::X.direction()),
        Axis::Z => (Axis::X.direction(), Axis::Y.direction()),
    }
}

impl Gizmo {
    pub fn new(pivot: Vec3, size: f32) -> Gizmo {
        Gizmo { pivot, size }
    }

    /// Everything to draw. Move and scale handles are a long thin shaft plus a
    /// short thick tip (the arrow head, or the box at the end of a scale
    /// handle); rotate handles are three rings.
    pub fn lines(&self, kind: GizmoKind) -> Vec<GizmoLine> {
        let (p, s) = (self.pivot, self.size);
        let mut out = Vec::new();
        match kind {
            GizmoKind::Move | GizmoKind::Scale => {
                let shaft_end = if kind == GizmoKind::Move { 0.8 } else { 0.85 };
                let tip_width = if kind == GizmoKind::Move { 9.0 } else { 11.0 };
                for axis in Axis::ALL {
                    let d = axis.direction();
                    let handle = Handle::Axis(axis);
                    out.push(GizmoLine {
                        a: p,
                        b: p + d * (s * shaft_end),
                        handle,
                        width_px: 2.5,
                    });
                    out.push(GizmoLine {
                        a: p + d * (s * shaft_end),
                        b: p + d * s,
                        handle,
                        width_px: tip_width,
                    });
                }
                if kind == GizmoKind::Scale {
                    // A short stub, drawn as a fat blob at the centre.
                    out.push(GizmoLine {
                        a: p,
                        b: p + Vec3::ONE * (s * 0.02),
                        handle: Handle::Uniform,
                        width_px: 14.0,
                    });
                }
            }
            GizmoKind::Rotate => {
                for axis in Axis::ALL {
                    let (u, v) = ring_basis(axis);
                    let point = |i: usize| {
                        let angle = std::f32::consts::TAU * i as f32 / RING_SEGMENTS as f32;
                        p + (u * angle.cos() + v * angle.sin()) * s
                    };
                    for i in 0..RING_SEGMENTS {
                        out.push(GizmoLine {
                            a: point(i),
                            b: point(i + 1),
                            handle: Handle::Axis(axis),
                            width_px: 2.5,
                        });
                    }
                }
            }
        }
        out
    }

    /// Which handle is under the mouse, if any. `mouse_px` and the result of
    /// projecting through `view_proj` are both in pixels of a `viewport`-sized
    /// window; handles within `tolerance_px` of the mouse count.
    pub fn hit(
        &self,
        kind: GizmoKind,
        view_proj: &Mat4,
        viewport: (f32, f32),
        mouse_px: (f32, f32),
        tolerance_px: f32,
    ) -> Option<Handle> {
        let to_px = |p: Vec3| -> Option<(f32, f32)> {
            let n = view_proj.project_point(p)?;
            // Behind the camera (or beyond the far plane) has no place on screen.
            if !(0.0..=1.0).contains(&n.z) {
                return None;
            }
            Some((
                (n.x + 1.0) * 0.5 * viewport.0,
                (1.0 - n.y) * 0.5 * viewport.1,
            ))
        };
        let mut best: Option<(f32, Handle)> = None;
        for line in self.lines(kind) {
            let (Some(a), Some(b)) = (to_px(line.a), to_px(line.b)) else {
                continue;
            };
            let mut d = distance_to_segment(mouse_px, a, b);
            if line.handle == Handle::Uniform {
                // The centre blob wins over the axes that start under it.
                d *= 0.5;
            }
            let better = best.is_none_or(|(bd, bh)| {
                d < bd || (d == bd && line.handle == Handle::Uniform && bh != Handle::Uniform)
            });
            if d <= tolerance_px && better {
                best = Some((d, line.handle));
            }
        }
        best.map(|(_, h)| h)
    }
}

fn distance_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (abx, aby) = (b.0 - a.0, b.1 - a.1);
    let len_sq = abx * abx + aby * aby;
    let t = if len_sq < 1e-9 {
        0.0
    } else {
        (((p.0 - a.0) * abx + (p.1 - a.1) * aby) / len_sq).clamp(0.0, 1.0)
    };
    (p.0 - (a.0 + abx * t)).hypot(p.1 - (a.1 + aby * t))
}

/// How far along a line (through `origin`, heading `direction`) the point
/// nearest to the mouse ray lies. This is how a drag along an axis is
/// measured. `None` when the ray runs parallel to the line, since then there
/// is no single nearest point.
pub fn axis_param(origin: Vec3, direction: Vec3, ray: &Ray) -> Option<f32> {
    let u = direction.normalized();
    let v = ray.direction;
    let w0 = origin - ray.origin;
    let b = u.dot(v);
    let denom = 1.0 - b * b;
    if denom < 1e-6 {
        return None;
    }
    Some((b * v.dot(w0) - u.dot(w0)) / denom)
}

/// Where the mouse ray meets the flat plane through `pivot` facing along
/// `axis`, as an arrow from the pivot. `None` if the ray is nearly parallel
/// to the plane.
pub fn plane_offset(pivot: Vec3, axis: Vec3, ray: &Ray) -> Option<Vec3> {
    let n = axis.normalized();
    let facing = ray.direction.dot(n);
    if facing.abs() < 1e-5 {
        return None;
    }
    let s = (pivot - ray.origin).dot(n) / facing;
    Some(ray.at(s) - pivot)
}

/// The signed angle, in radians, that takes arrow `from` round to arrow `to`
/// about `axis` (positive is counter-clockwise looking down the axis toward
/// the origin).
pub fn angle_about(axis: Vec3, from: Vec3, to: Vec3) -> f32 {
    let n = axis.normalized();
    n.dot(from.cross(to)).atan2(from.dot(to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    fn down(x: f32, z: f32) -> Ray {
        Ray::new(Vec3::new(x, 10.0, z), Vec3::new(0.0, -1.0, 0.0))
    }

    #[test]
    fn nearest_point_on_an_axis_to_a_ray() {
        let x_axis = Vec3::new(1.0, 0.0, 0.0);
        // A ray passing over x = 3 at some height and depth.
        let ray = Ray::new(Vec3::new(3.0, 5.0, 10.0), Vec3::new(0.0, 0.0, -1.0));
        let t = axis_param(Vec3::ZERO, x_axis, &ray).unwrap();
        assert!((t - 3.0).abs() < 1e-5);
        // Measured from a different starting point on the line.
        let t = axis_param(Vec3::new(1.0, 0.0, 0.0), x_axis, &ray).unwrap();
        assert!((t - 2.0).abs() < 1e-5);
        // A ray running along the line has no single nearest point.
        let along = Ray::new(Vec3::new(0.0, 1.0, 0.0), x_axis);
        assert!(axis_param(Vec3::ZERO, x_axis, &along).is_none());
    }

    #[test]
    fn angles_about_an_axis() {
        let y = Vec3::new(0.0, 1.0, 0.0);
        let x = Vec3::new(1.0, 0.0, 0.0);
        let minus_z = Vec3::new(0.0, 0.0, -1.0);
        // A quarter turn about +y takes x to -z.
        assert!((angle_about(y, x, minus_z) - FRAC_PI_2).abs() < 1e-5);
        assert!((angle_about(y, minus_z, x) + FRAC_PI_2).abs() < 1e-5);
        assert!(angle_about(y, x, x).abs() < 1e-6);
    }

    #[test]
    fn ray_meets_the_rotation_plane() {
        let y = Vec3::new(0.0, 1.0, 0.0);
        let offset = plane_offset(Vec3::new(1.0, 2.0, 0.0), y, &down(3.0, 4.0)).unwrap();
        // Straight down onto the plane y = 2 at (3, 2, 4); pivot is (1, 2, 0).
        assert!(offset.approx_eq(Vec3::new(2.0, 0.0, 4.0), 1e-5));
        // A ray sliding along the plane never meets it.
        let flat = Ray::new(Vec3::new(0.0, 2.0, 0.0), Vec3::new(1.0, 0.0, 0.0));
        assert!(plane_offset(Vec3::new(0.0, 2.0, 0.0), y, &flat).is_none());
    }

    fn front_view() -> (Mat4, (f32, f32)) {
        let vp = Mat4::perspective(0.8, 1.0, 0.1, 100.0).mul(&Mat4::look_at(
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ));
        (vp, (800.0, 800.0))
    }

    fn px(vp: &Mat4, size: (f32, f32), p: Vec3) -> (f32, f32) {
        let n = vp.project_point(p).unwrap();
        ((n.x + 1.0) * 0.5 * size.0, (1.0 - n.y) * 0.5 * size.1)
    }

    #[test]
    fn line_counts() {
        let g = Gizmo::new(Vec3::ZERO, 1.0);
        assert_eq!(g.lines(GizmoKind::Move).len(), 6);
        assert_eq!(g.lines(GizmoKind::Scale).len(), 7);
        assert_eq!(g.lines(GizmoKind::Rotate).len(), 3 * RING_SEGMENTS);
        // Every move handle lies along its own axis.
        for l in g.lines(GizmoKind::Move) {
            let Handle::Axis(a) = l.handle else { panic!() };
            let d = (l.b - l.a).normalized();
            assert!(d.approx_eq(a.direction(), 1e-5));
        }
    }

    #[test]
    fn picking_move_and_scale_handles() {
        let (vp, size) = front_view();
        let g = Gizmo::new(Vec3::ZERO, 1.0);
        let hit = |kind, p: Vec3, tol| g.hit(kind, &vp, size, px(&vp, size, p), tol);
        let mid = |a: Axis| a.direction() * 0.5;
        assert_eq!(
            hit(GizmoKind::Move, mid(Axis::X), 8.0),
            Some(Handle::Axis(Axis::X))
        );
        assert_eq!(
            hit(GizmoKind::Move, mid(Axis::Y), 8.0),
            Some(Handle::Axis(Axis::Y))
        );
        // The tip counts too.
        assert_eq!(
            hit(GizmoKind::Move, Axis::X.direction() * 0.95, 8.0),
            Some(Handle::Axis(Axis::X))
        );
        // Far from everything.
        assert_eq!(hit(GizmoKind::Move, Vec3::new(1.5, 1.5, 0.0), 8.0), None);
        // The middle is the uniform handle for scale, and nothing for move.
        assert_eq!(
            hit(GizmoKind::Scale, Vec3::ZERO, 8.0),
            Some(Handle::Uniform)
        );
        assert_ne!(hit(GizmoKind::Move, Vec3::ZERO, 8.0), Some(Handle::Uniform));
        // A little way along an axis picks that axis, not the middle.
        assert_eq!(
            hit(GizmoKind::Scale, Axis::Y.direction() * 0.7, 8.0),
            Some(Handle::Axis(Axis::Y))
        );
    }

    #[test]
    fn picking_rotation_rings() {
        let (vp, size) = front_view();
        let g = Gizmo::new(Vec3::ZERO, 1.0);
        // The z ring faces the camera: a circle in the x-y plane.
        let on_z = Vec3::new(
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
        );
        assert_eq!(
            g.hit(GizmoKind::Rotate, &vp, size, px(&vp, size, on_z), 6.0),
            Some(Handle::Axis(Axis::Z))
        );
        // Inside the ring, away from every ring.
        assert_eq!(
            g.hit(
                GizmoKind::Rotate,
                &vp,
                size,
                px(&vp, size, Vec3::new(0.3, 0.2, 0.0)),
                6.0
            ),
            None
        );
    }

    #[test]
    fn handles_behind_the_camera_are_ignored() {
        let (vp, size) = front_view();
        let g = Gizmo::new(Vec3::new(0.0, 0.0, 20.0), 1.0);
        assert_eq!(
            g.hit(GizmoKind::Move, &vp, size, (400.0, 400.0), 1000.0),
            None
        );
    }
}
