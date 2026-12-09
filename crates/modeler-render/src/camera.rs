//! An orbit camera: it circles a target point, the way the viewport in
//! Blender or 3ds Max behaves when you drag with the middle mouse button.
//!
//! The camera is described by *where it looks* (the target), *how far back it
//! stands* (distance), and *which direction it stands in* (yaw and pitch).
//! Yaw swings it around the vertical axis; pitch lifts it up or down.
//! Everything here is plain math, so it is tested without any GPU.

use modeler_core::{Mat4, Vec3};

const UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);
/// Stop just short of straight up/down, where "which way is up" is undefined
/// and the view would flip.
const MAX_PITCH: f32 = 1.553; // ~89 degrees

#[derive(Clone, Debug)]
pub struct OrbitCamera {
    /// The point the camera looks at and circles around.
    pub target: Vec3,
    /// How far the camera stands from the target.
    pub distance: f32,
    /// Swing around the vertical axis, in radians. Zero puts the camera on the +z side.
    pub yaw: f32,
    /// Elevation above the ground plane, in radians. Positive looks down on the target.
    pub pitch: f32,
    /// Full vertical field of view in radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            distance: 8.0,
            yaw: 0.6,
            pitch: 0.45,
            fov_y: 45f32.to_radians(),
            near: 0.05,
            far: 2000.0,
        }
    }
}

impl OrbitCamera {
    /// Where the camera is standing in the world.
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + Vec3::new(cp * sy, sp, cp * cy) * self.distance
    }

    /// Unit vector from the camera toward the target.
    pub fn forward(&self) -> Vec3 {
        (self.target - self.eye()).normalized()
    }

    /// Unit vector pointing to the camera's right.
    pub fn right(&self) -> Vec3 {
        self.forward().cross(UP).normalized()
    }

    /// Unit vector pointing up on the camera's screen.
    pub fn up(&self) -> Vec3 {
        self.right().cross(self.forward())
    }

    pub fn view_matrix(&self) -> Mat4 {
        Mat4::look_at(self.eye(), self.target, UP)
    }

    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        Mat4::perspective(self.fov_y, aspect, self.near, self.far)
    }

    /// The single matrix that takes a world point to the screen.
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        self.projection_matrix(aspect).mul(&self.view_matrix())
    }

    /// Swing the camera around the target. `dx` and `dy` are radians:
    /// positive `dx` moves the camera to the right of where it was looking,
    /// positive `dy` lifts it higher.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx;
        self.pitch = (self.pitch + dy).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Slide the target (and so the whole view) sideways and up/down on the
    /// screen. `dx` and `dy` are fractions of the visible height, so dragging
    /// across the viewport moves the scene by the same amount you dragged,
    /// no matter how far in or out you are zoomed.
    pub fn pan(&mut self, dx: f32, dy: f32) {
        let visible_height = 2.0 * self.distance * (self.fov_y * 0.5).tan();
        self.target =
            self.target - self.right() * (dx * visible_height) + self.up() * (dy * visible_height);
    }

    /// Move closer (factor below 1) or further away (factor above 1).
    /// Scaling the distance, rather than adding to it, makes each scroll step
    /// feel the same near an object as far from it.
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(self.near * 2.0, self.far * 0.5);
    }

    /// Point the camera at a box so that all of it is visible.
    pub fn frame_bounds(&mut self, min: Vec3, max: Vec3) {
        self.target = (min + max) * 0.5;
        let radius = ((max - min).length() * 0.5).max(0.01);
        // Stand far enough back that a sphere around the box fits the lens,
        // with 20% breathing room around it.
        self.distance = radius / (self.fov_y * 0.5).sin() * 1.2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eye_is_exactly_distance_away_from_target() {
        let cam = OrbitCamera {
            target: Vec3::new(1.0, 2.0, 3.0),
            distance: 7.0,
            yaw: 1.3,
            pitch: -0.4,
            ..Default::default()
        };
        assert!(((cam.eye() - cam.target).length() - 7.0).abs() < 1e-4);
    }

    #[test]
    fn zero_yaw_and_pitch_stands_on_positive_z() {
        let cam = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 5.0,
            ..Default::default()
        };
        assert!(cam.eye().approx_eq(Vec3::new(0.0, 0.0, 5.0), 1e-5));
    }

    #[test]
    fn the_target_is_always_in_the_middle_of_the_screen() {
        let mut cam = OrbitCamera::default();
        cam.orbit(0.8, -0.3);
        cam.pan(0.1, 0.05);
        let vp = cam.view_projection(1.6);
        let m = &vp.m;
        let p = cam.target;
        let w = m[3] * p.x + m[7] * p.y + m[11] * p.z + m[15];
        let x = (m[0] * p.x + m[4] * p.y + m[8] * p.z + m[12]) / w;
        let y = (m[1] * p.x + m[5] * p.y + m[9] * p.z + m[13]) / w;
        assert!(x.abs() < 1e-4 && y.abs() < 1e-4);
    }

    #[test]
    fn pitch_cannot_flip_over_the_top() {
        let mut cam = OrbitCamera::default();
        cam.orbit(0.0, 10.0);
        assert!(cam.pitch < std::f32::consts::FRAC_PI_2);
        cam.orbit(0.0, -20.0);
        assert!(cam.pitch > -std::f32::consts::FRAC_PI_2);
    }

    #[test]
    fn panning_keeps_the_distance_and_moves_sideways_only() {
        let mut cam = OrbitCamera::default();
        let before_dist = cam.distance;
        let before_target = cam.target;
        cam.pan(0.2, 0.0);
        assert_eq!(cam.distance, before_dist);
        let moved = cam.target - before_target;
        // Sideways on screen means perpendicular to the viewing direction.
        assert!(moved.dot(cam.forward()).abs() < 1e-4);
        assert!(moved.length() > 0.1);
    }

    #[test]
    fn zoom_scales_distance_and_stays_in_range() {
        let mut cam = OrbitCamera::default();
        cam.zoom(0.5);
        assert!((cam.distance - 4.0).abs() < 1e-5);
        cam.zoom(1e-9);
        assert!(cam.distance >= cam.near);
    }

    #[test]
    fn framing_a_box_makes_all_its_corners_visible() {
        let mut cam = OrbitCamera::default();
        let (lo, hi) = (Vec3::new(-3.0, 0.0, -1.0), Vec3::new(5.0, 2.0, 4.0));
        cam.frame_bounds(lo, hi);
        let vp = cam.view_projection(1.0);
        let m = &vp.m;
        for &x in &[lo.x, hi.x] {
            for &y in &[lo.y, hi.y] {
                for &z in &[lo.z, hi.z] {
                    let w = m[3] * x + m[7] * y + m[11] * z + m[15];
                    let cx = (m[0] * x + m[4] * y + m[8] * z + m[12]) / w;
                    let cy = (m[1] * x + m[5] * y + m[9] * z + m[13]) / w;
                    assert!(cx.abs() <= 1.0 && cy.abs() <= 1.0, "corner off screen");
                }
            }
        }
    }
}
