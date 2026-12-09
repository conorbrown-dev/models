//! Minimal 3D math: vectors, quaternions, 4x4 matrices and TRS transforms.
//!
//! Matrices are stored column-major (the layout GPUs expect), so the element
//! for column `c` and row `r` lives at index `c * 4 + r`.

use std::ops::{Add, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const ONE: Vec3 = Vec3 {
        x: 1.0,
        y: 1.0,
        z: 1.0,
    };

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    /// Unit-length copy, or zero if the vector has no length (avoids NaNs).
    pub fn normalized(self) -> Vec3 {
        let len = self.length();
        if len > f32::EPSILON {
            self * (1.0 / len)
        } else {
            Vec3::ZERO
        }
    }

    pub fn min(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }

    pub fn max(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }

    pub fn approx_eq(self, o: Vec3, eps: f32) -> bool {
        (self - o).length() <= eps
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}
impl Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        Vec3::new(-self.x, -self.y, -self.z)
    }
}

/// A rotation stored as a unit quaternion. Unlike three Euler angles it has no
/// gimbal lock and interpolates smoothly, which matters for animation later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Quat {
    pub const IDENTITY: Quat = Quat {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };

    pub fn from_axis_angle(axis: Vec3, radians: f32) -> Quat {
        let a = axis.normalized();
        let (s, c) = (radians * 0.5).sin_cos();
        Quat {
            x: a.x * s,
            y: a.y * s,
            z: a.z * s,
            w: c,
        }
    }

    /// The rotation that turns the x, y and z axes into the three given
    /// directions, which must be unit length, at right angles to each other,
    /// and right-handed (x cross y is z).
    pub fn from_axes(x: Vec3, y: Vec3, z: Vec3) -> Quat {
        // The axes are the columns of a rotation matrix; read the quaternion
        // back out of it, starting from whichever term is largest so the
        // square root never gets close to zero.
        let (m00, m11, m22) = (x.x, y.y, z.z);
        let (m10, m01, m20, m02, m21, m12) = (x.y, y.x, x.z, z.x, y.z, z.y);
        let trace = m00 + m11 + m22;
        let q = if trace > 0.0 {
            let s = (trace + 1.0).sqrt() * 2.0;
            Quat {
                w: s / 4.0,
                x: (m21 - m12) / s,
                y: (m02 - m20) / s,
                z: (m10 - m01) / s,
            }
        } else if m00 > m11 && m00 > m22 {
            let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
            Quat {
                w: (m21 - m12) / s,
                x: s / 4.0,
                y: (m01 + m10) / s,
                z: (m02 + m20) / s,
            }
        } else if m11 > m22 {
            let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
            Quat {
                w: (m02 - m20) / s,
                x: (m01 + m10) / s,
                y: s / 4.0,
                z: (m12 + m21) / s,
            }
        } else {
            let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
            Quat {
                w: (m10 - m01) / s,
                x: (m02 + m20) / s,
                y: (m12 + m21) / s,
                z: s / 4.0,
            }
        };
        let len = (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w).sqrt();
        Quat {
            x: q.x / len,
            y: q.y / len,
            z: q.z / len,
            w: q.w / len,
        }
    }

    pub fn rotate(self, v: Vec3) -> Vec3 {
        let q = Vec3::new(self.x, self.y, self.z);
        let t = q.cross(v) * 2.0;
        v + t * self.w + q.cross(t)
    }
}

/// Combine two rotations: `a * b` applies `b` first, then `a`.
impl Mul for Quat {
    type Output = Quat;
    fn mul(self, rhs: Quat) -> Quat {
        Quat {
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
        }
    }
}

impl Default for Quat {
    fn default() -> Self {
        Quat::IDENTITY
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4 {
    pub m: [f32; 16],
}

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4 {
        m: [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ],
    };

    /// Matrix product `self * rhs`: applying the result to a point applies
    /// `rhs` first, then `self`.
    pub fn mul(&self, rhs: &Mat4) -> Mat4 {
        let mut out = [0.0f32; 16];
        for c in 0..4 {
            for r in 0..4 {
                let mut sum = 0.0;
                for k in 0..4 {
                    sum += self.m[k * 4 + r] * rhs.m[c * 4 + k];
                }
                out[c * 4 + r] = sum;
            }
        }
        Mat4 { m: out }
    }

    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        let m = &self.m;
        Vec3::new(
            m[0] * p.x + m[4] * p.y + m[8] * p.z + m[12],
            m[1] * p.x + m[5] * p.y + m[9] * p.z + m[13],
            m[2] * p.x + m[6] * p.y + m[10] * p.z + m[14],
        )
    }

    /// Like [`Mat4::transform_point`] but for matrices that include a
    /// perspective lens: after multiplying, the result is divided by the
    /// "distance factor" that makes far things small. Returns `None` if that
    /// factor is zero, which means the point has no position on screen.
    pub fn project_point(&self, p: Vec3) -> Option<Vec3> {
        let m = &self.m;
        let w = m[3] * p.x + m[7] * p.y + m[11] * p.z + m[15];
        if w.abs() < 1e-12 {
            return None;
        }
        Some(Vec3::new(
            (m[0] * p.x + m[4] * p.y + m[8] * p.z + m[12]) / w,
            (m[1] * p.x + m[5] * p.y + m[9] * p.z + m[13]) / w,
            (m[2] * p.x + m[6] * p.y + m[10] * p.z + m[14]) / w,
        ))
    }

    /// Move a direction (not a position): rotation and scale apply, the
    /// translation part is ignored. Use this for normals and ray directions.
    pub fn transform_vector(&self, v: Vec3) -> Vec3 {
        let m = &self.m;
        Vec3::new(
            m[0] * v.x + m[4] * v.y + m[8] * v.z,
            m[1] * v.x + m[5] * v.y + m[9] * v.z,
            m[2] * v.x + m[6] * v.y + m[10] * v.z,
        )
    }

    /// A camera placed at `eye`, looking at `target`, with `up` as the
    /// rough "which way is up" hint. The result moves the world so that the
    /// camera sits at the origin looking down the negative z axis.
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
        let forward = (target - eye).normalized();
        let right = forward.cross(up).normalized();
        let true_up = right.cross(forward);
        Mat4 {
            m: [
                right.x,
                true_up.x,
                -forward.x,
                0.0,
                right.y,
                true_up.y,
                -forward.y,
                0.0,
                right.z,
                true_up.z,
                -forward.z,
                0.0,
                -right.dot(eye),
                -true_up.dot(eye),
                forward.dot(eye),
                1.0,
            ],
        }
    }

    /// A perspective lens. `fov_y` is the full vertical field of view in
    /// radians and `aspect` is width divided by height. Depth maps the near
    /// plane to 0 and the far plane to 1, which is what wgpu, Vulkan, Metal
    /// and DirectX all use (OpenGL differs, but we do not target it).
    pub fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let f = 1.0 / (fov_y * 0.5).tan();
        let mut m = [0.0f32; 16];
        m[0] = f / aspect;
        m[5] = f;
        m[10] = far / (near - far);
        m[11] = -1.0;
        m[14] = near * far / (near - far);
        Mat4 { m }
    }

    /// The matrix that undoes this one, or `None` if it squashes space flat
    /// (a zero scale, say) and so cannot be undone.
    pub fn inverse(&self) -> Option<Mat4> {
        let a = &self.m;
        let mut inv = [0.0f32; 16];
        inv[0] = a[5] * a[10] * a[15] - a[5] * a[11] * a[14] - a[9] * a[6] * a[15]
            + a[9] * a[7] * a[14]
            + a[13] * a[6] * a[11]
            - a[13] * a[7] * a[10];
        inv[4] = -a[4] * a[10] * a[15] + a[4] * a[11] * a[14] + a[8] * a[6] * a[15]
            - a[8] * a[7] * a[14]
            - a[12] * a[6] * a[11]
            + a[12] * a[7] * a[10];
        inv[8] = a[4] * a[9] * a[15] - a[4] * a[11] * a[13] - a[8] * a[5] * a[15]
            + a[8] * a[7] * a[13]
            + a[12] * a[5] * a[11]
            - a[12] * a[7] * a[9];
        inv[12] = -a[4] * a[9] * a[14] + a[4] * a[10] * a[13] + a[8] * a[5] * a[14]
            - a[8] * a[6] * a[13]
            - a[12] * a[5] * a[10]
            + a[12] * a[6] * a[9];
        inv[1] = -a[1] * a[10] * a[15] + a[1] * a[11] * a[14] + a[9] * a[2] * a[15]
            - a[9] * a[3] * a[14]
            - a[13] * a[2] * a[11]
            + a[13] * a[3] * a[10];
        inv[5] = a[0] * a[10] * a[15] - a[0] * a[11] * a[14] - a[8] * a[2] * a[15]
            + a[8] * a[3] * a[14]
            + a[12] * a[2] * a[11]
            - a[12] * a[3] * a[10];
        inv[9] = -a[0] * a[9] * a[15] + a[0] * a[11] * a[13] + a[8] * a[1] * a[15]
            - a[8] * a[3] * a[13]
            - a[12] * a[1] * a[11]
            + a[12] * a[3] * a[9];
        inv[13] = a[0] * a[9] * a[14] - a[0] * a[10] * a[13] - a[8] * a[1] * a[14]
            + a[8] * a[2] * a[13]
            + a[12] * a[1] * a[10]
            - a[12] * a[2] * a[9];
        inv[2] = a[1] * a[6] * a[15] - a[1] * a[7] * a[14] - a[5] * a[2] * a[15]
            + a[5] * a[3] * a[14]
            + a[13] * a[2] * a[7]
            - a[13] * a[3] * a[6];
        inv[6] = -a[0] * a[6] * a[15] + a[0] * a[7] * a[14] + a[4] * a[2] * a[15]
            - a[4] * a[3] * a[14]
            - a[12] * a[2] * a[7]
            + a[12] * a[3] * a[6];
        inv[10] = a[0] * a[5] * a[15] - a[0] * a[7] * a[13] - a[4] * a[1] * a[15]
            + a[4] * a[3] * a[13]
            + a[12] * a[1] * a[7]
            - a[12] * a[3] * a[5];
        inv[14] = -a[0] * a[5] * a[14] + a[0] * a[6] * a[13] + a[4] * a[1] * a[14]
            - a[4] * a[2] * a[13]
            - a[12] * a[1] * a[6]
            + a[12] * a[2] * a[5];
        inv[3] = -a[1] * a[6] * a[11] + a[1] * a[7] * a[10] + a[5] * a[2] * a[11]
            - a[5] * a[3] * a[10]
            - a[9] * a[2] * a[7]
            + a[9] * a[3] * a[6];
        inv[7] = a[0] * a[6] * a[11] - a[0] * a[7] * a[10] - a[4] * a[2] * a[11]
            + a[4] * a[3] * a[10]
            + a[8] * a[2] * a[7]
            - a[8] * a[3] * a[6];
        inv[11] = -a[0] * a[5] * a[11] + a[0] * a[7] * a[9] + a[4] * a[1] * a[11]
            - a[4] * a[3] * a[9]
            - a[8] * a[1] * a[7]
            + a[8] * a[3] * a[5];
        inv[15] = a[0] * a[5] * a[10] - a[0] * a[6] * a[9] - a[4] * a[1] * a[10]
            + a[4] * a[2] * a[9]
            + a[8] * a[1] * a[6]
            - a[8] * a[2] * a[5];
        let det = a[0] * inv[0] + a[1] * inv[4] + a[2] * inv[8] + a[3] * inv[12];
        if det.abs() < 1e-12 {
            return None;
        }
        let inv_det = 1.0 / det;
        for v in inv.iter_mut() {
            *v *= inv_det;
        }
        Some(Mat4 { m: inv })
    }
}

/// Position, rotation and scale of a scene node relative to its parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Transform {
    pub const IDENTITY: Transform = Transform {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    pub fn from_translation(t: Vec3) -> Transform {
        Transform {
            translation: t,
            ..Transform::IDENTITY
        }
    }

    /// Take a matrix apart into position, rotation and scale: the reverse of
    /// [`Transform::to_matrix`]. Exact for matrices that were built that way.
    /// A matrix that also shears (which a position, rotation and scale cannot
    /// describe) is approximated: the rotation follows the first two axes and
    /// the shear is dropped.
    pub fn from_matrix(matrix: &Mat4) -> Transform {
        let m = &matrix.m;
        let c0 = Vec3::new(m[0], m[1], m[2]);
        let c1 = Vec3::new(m[4], m[5], m[6]);
        let c2 = Vec3::new(m[8], m[9], m[10]);
        let x = c0.normalized();
        let y = (c1 - x * x.dot(c1)).normalized();
        let z = x.cross(y);
        Transform {
            translation: Vec3::new(m[12], m[13], m[14]),
            rotation: Quat::from_axes(x, y, z),
            scale: Vec3::new(c0.length(), y.dot(c1), z.dot(c2)),
        }
    }

    /// Scale first, then rotate, then translate (the usual convention).
    pub fn to_matrix(&self) -> Mat4 {
        let q = self.rotation;
        let (x2, y2, z2) = (q.x + q.x, q.y + q.y, q.z + q.z);
        let (xx, yy, zz) = (q.x * x2, q.y * y2, q.z * z2);
        let (xy, xz, yz) = (q.x * y2, q.x * z2, q.y * z2);
        let (wx, wy, wz) = (q.w * x2, q.w * y2, q.w * z2);
        let s = self.scale;
        let t = self.translation;
        Mat4 {
            m: [
                (1.0 - (yy + zz)) * s.x,
                (xy + wz) * s.x,
                (xz - wy) * s.x,
                0.0,
                (xy - wz) * s.y,
                (1.0 - (xx + zz)) * s.y,
                (yz + wx) * s.y,
                0.0,
                (xz + wy) * s.z,
                (yz - wx) * s.z,
                (1.0 - (xx + yy)) * s.z,
                0.0,
                t.x,
                t.y,
                t.z,
                1.0,
            ],
        }
    }
}

impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    #[test]
    fn a_matrix_built_from_a_transform_comes_apart_again() {
        let cases = [
            Transform::IDENTITY,
            Transform {
                translation: Vec3::new(1.0, -2.0, 3.0),
                rotation: Quat::from_axis_angle(Vec3::new(1.0, 2.0, 3.0), 1.1),
                scale: Vec3::new(2.0, 0.5, 3.0),
            },
            Transform {
                translation: Vec3::ZERO,
                rotation: Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), std::f32::consts::PI),
                scale: Vec3::ONE,
            },
            Transform {
                translation: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::from_axis_angle(Vec3::new(0.3, -1.0, 0.2), 2.9),
                scale: Vec3::new(1.0, 1.0, -2.0),
            },
        ];
        for t in cases {
            let back = Transform::from_matrix(&t.to_matrix());
            // Compare by what they do, since a rotation and its negation are
            // the same turn.
            for v in [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.3, -0.7, 1.9)] {
                let (a, b) = (
                    t.to_matrix().transform_point(v),
                    back.to_matrix().transform_point(v),
                );
                assert!(a.approx_eq(b, 1e-4), "{t:?}: {a:?} vs {b:?}");
            }
            assert!(
                back.scale.approx_eq(t.scale, 1e-4),
                "{:?} vs {:?}",
                back.scale,
                t.scale
            );
        }
    }

    #[test]
    fn cross_of_x_and_y_is_z() {
        let z = Vec3::new(1.0, 0.0, 0.0).cross(Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(z, Vec3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn normalizing_zero_vector_does_not_produce_nan() {
        assert_eq!(Vec3::ZERO.normalized(), Vec3::ZERO);
    }

    #[test]
    fn quarter_turn_about_y_sends_x_to_negative_z() {
        let q = Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), FRAC_PI_2);
        assert!(q
            .rotate(Vec3::new(1.0, 0.0, 0.0))
            .approx_eq(Vec3::new(0.0, 0.0, -1.0), 1e-5));
    }

    #[test]
    fn multiplying_quaternions_applies_the_right_one_first() {
        let y = Vec3::new(0.0, 1.0, 0.0);
        let z = Vec3::new(0.0, 0.0, 1.0);
        let turn_y = Quat::from_axis_angle(y, FRAC_PI_2);
        let turn_z = Quat::from_axis_angle(z, FRAC_PI_2);
        let p = Vec3::new(1.0, 0.0, 0.0);
        // Turning about z first sends x to y, and turning about y leaves y alone.
        assert!((turn_y * turn_z).rotate(p).approx_eq(y, 1e-5));
        assert!((turn_y * turn_z)
            .rotate(p)
            .approx_eq(turn_y.rotate(turn_z.rotate(p)), 1e-5));
    }

    #[test]
    fn matrix_agrees_with_quaternion_rotation() {
        let t = Transform {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_axis_angle(Vec3::new(1.0, 1.0, 0.0), 0.7),
            scale: Vec3::new(2.0, 2.0, 2.0),
        };
        let p = Vec3::new(0.3, -0.4, 0.9);
        let expected = t.rotation.rotate(p * 2.0) + t.translation;
        assert!(t.to_matrix().transform_point(p).approx_eq(expected, 1e-5));
    }

    #[test]
    fn multiplying_applies_right_hand_matrix_first() {
        let move_x = Transform::from_translation(Vec3::new(5.0, 0.0, 0.0)).to_matrix();
        let scale2 = Transform {
            scale: Vec3::new(2.0, 2.0, 2.0),
            ..Transform::IDENTITY
        }
        .to_matrix();
        // scale then move: (1,0,0) -> (2,0,0) -> (7,0,0)
        let p = move_x
            .mul(&scale2)
            .transform_point(Vec3::new(1.0, 0.0, 0.0));
        assert!(p.approx_eq(Vec3::new(7.0, 0.0, 0.0), 1e-6));
    }

    #[test]
    fn look_at_puts_the_target_straight_ahead() {
        let eye = Vec3::new(3.0, 4.0, 5.0);
        let target = Vec3::new(0.0, 1.0, 0.0);
        let view = Mat4::look_at(eye, target, Vec3::new(0.0, 1.0, 0.0));
        // The eye becomes the origin, and the target lies on the -z axis,
        // at the same distance it was from the eye.
        assert!(view.transform_point(eye).approx_eq(Vec3::ZERO, 1e-5));
        let t = view.transform_point(target);
        let dist = (target - eye).length();
        assert!(t.approx_eq(Vec3::new(0.0, 0.0, -dist), 1e-4));
    }

    #[test]
    fn perspective_sends_near_to_zero_and_far_to_one() {
        let p = Mat4::perspective(1.0, 1.5, 0.1, 100.0);
        for (z, expected) in [(-0.1, 0.0), (-100.0, 1.0)] {
            let m = &p.m;
            let clip_z = m[10] * z + m[14];
            let clip_w = m[11] * z;
            assert!((clip_z / clip_w - expected).abs() < 1e-4);
        }
    }

    #[test]
    fn inverse_undoes_a_transform() {
        let t = Transform {
            translation: Vec3::new(1.0, -2.0, 3.0),
            rotation: Quat::from_axis_angle(Vec3::new(0.0, 1.0, 1.0), 1.1),
            scale: Vec3::new(2.0, 0.5, 3.0),
        }
        .to_matrix();
        let p = Vec3::new(0.7, 0.2, -1.3);
        let back = t.inverse().unwrap().transform_point(t.transform_point(p));
        assert!(back.approx_eq(p, 1e-4));
    }

    #[test]
    fn inverse_of_a_perspective_lens_round_trips() {
        let m = Mat4::perspective(0.9, 1.3, 0.1, 50.0).mul(&Mat4::look_at(
            Vec3::new(2.0, 3.0, 4.0),
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ));
        let id = m.mul(&m.inverse().unwrap());
        for (i, v) in id.m.iter().enumerate() {
            let want = if i % 5 == 0 { 1.0 } else { 0.0 };
            assert!((v - want).abs() < 1e-3, "element {i} was {v}");
        }
    }

    #[test]
    fn a_flattened_matrix_has_no_inverse() {
        let flat = Transform {
            scale: Vec3::new(1.0, 0.0, 1.0),
            ..Transform::IDENTITY
        }
        .to_matrix();
        assert!(flat.inverse().is_none());
    }

    #[test]
    fn projecting_then_unprojecting_returns_the_same_point() {
        let vp = Mat4::perspective(0.9, 1.3, 0.1, 50.0).mul(&Mat4::look_at(
            Vec3::new(2.0, 3.0, 4.0),
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
        ));
        let p = Vec3::new(0.4, -0.2, 0.7);
        let on_screen = vp.project_point(p).unwrap();
        let back = vp.inverse().unwrap().project_point(on_screen).unwrap();
        assert!(back.approx_eq(p, 1e-3));
    }

    #[test]
    fn transform_vector_ignores_translation() {
        let m = Transform::from_translation(Vec3::new(9.0, 9.0, 9.0)).to_matrix();
        let v = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(m.transform_vector(v), v);
    }
}
