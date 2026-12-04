//! First-person camera: position, yaw/pitch, projection, and the view
//! matrix wgpu shaders consume.
//!
//! Everything here is plain math so it can be unit-tested without a GPU.

use glam::{Mat4, Vec3};

/// Vertical field of view used when nothing else is configured.
pub const DEFAULT_FOV_Y: f32 = 70.0;
/// Near plane distance.
pub const NEAR: f32 = 0.05;
/// Far plane distance.
pub const FAR: f32 = 512.0;

/// A first-person camera.
#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    pub position: Vec3,
    /// Rotation around +Y, in radians. 0 looks toward -Z.
    pub yaw: f32,
    /// Rotation around the right axis, in radians, clamped to ±90°.
    pub pitch: f32,
    /// Vertical field of view, in degrees.
    pub fov_y: f32,
    pub aspect: f32,
}

impl Camera {
    pub fn new(position: Vec3, aspect: f32) -> Camera {
        Camera {
            position,
            yaw: 0.0,
            pitch: 0.0,
            fov_y: DEFAULT_FOV_Y,
            aspect: aspect.max(0.01),
        }
    }

    /// Unit vector the camera looks along.
    pub fn forward(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        Vec3::new(-sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch)
    }

    /// Unit vector pointing right of the view direction.
    pub fn right(&self) -> Vec3 {
        let forward = self.forward();
        forward.cross(Vec3::Y).normalize_or(Vec3::X)
    }

    /// Unit vector pointing up in screen space.
    pub fn up(&self) -> Vec3 {
        self.right().cross(self.forward()).normalize_or(Vec3::Y)
    }

    /// Applies a mouse delta (in radians) to the rotation.
    pub fn look(&mut self, delta_yaw: f32, delta_pitch: f32) {
        self.yaw = wrap_angle(self.yaw + delta_yaw);
        let limit = std::f32::consts::FRAC_PI_2 - 1e-3;
        self.pitch = (self.pitch + delta_pitch).clamp(-limit, limit);
    }

    /// Sets the aspect ratio, ignoring degenerate window sizes.
    pub fn set_aspect(&mut self, aspect: f32) {
        if aspect.is_finite() && aspect > 0.0 {
            self.aspect = aspect;
        }
    }

    /// View matrix (world → camera space).
    pub fn view(&self) -> Mat4 {
        glam::camera::rh::view::look_to_mat4(self.position, self.forward(), Vec3::Y)
    }

    /// Reversed-Z is not used; depth range is wgpu's 0..1 with Y up.
    pub fn projection(&self) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(
            self.fov_y.to_radians().clamp(1.0, 179.0),
            self.aspect,
            NEAR,
            FAR,
        )
    }

    pub fn view_projection(&self) -> Mat4 {
        self.projection() * self.view()
    }

    /// Eye position in the same float space the vertices use.
    pub fn eye(&self) -> Vec3 {
        self.position
    }
}

/// Wraps an angle into `-π..π`, keeping mouse look stable after many turns.
pub fn wrap_angle(angle: f32) -> f32 {
    let two_pi = std::f32::consts::TAU;
    let wrapped = (angle + std::f32::consts::PI).rem_euclid(two_pi) - std::f32::consts::PI;
    if wrapped == -std::f32::consts::PI {
        std::f32::consts::PI
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} != {b}");
    }

    #[test]
    fn identity_orientation_looks_along_minus_z() {
        let camera = Camera::new(Vec3::ZERO, 1.0);
        let forward = camera.forward();
        approx(forward.x, 0.0);
        approx(forward.y, 0.0);
        approx(forward.z, -1.0);
        assert!(camera.right().dot(Vec3::X) > 0.999);
        assert!(camera.up().dot(Vec3::Y) > 0.999);
    }

    #[test]
    fn yaw_turns_left_and_pitch_clamps() {
        let mut camera = Camera::new(Vec3::ZERO, 1.0);
        camera.look(std::f32::consts::FRAC_PI_2, 0.0);
        // Positive yaw turns toward -X.
        assert!(camera.forward().x < -0.999);
        camera.look(0.0, 10.0);
        assert!(camera.pitch < std::f32::consts::FRAC_PI_2);
        camera.look(0.0, -20.0);
        assert!(camera.pitch > -std::f32::consts::FRAC_PI_2);
    }

    #[test]
    fn angles_wrap_to_a_stable_range() {
        let mut angle = 0.0f32;
        for _ in 0..1000 {
            angle += 0.7;
            let wrapped = wrap_angle(angle);
            assert!((-std::f32::consts::PI..=std::f32::consts::PI).contains(&wrapped));
        }
        approx(wrap_angle(std::f32::consts::TAU), 0.0);
    }

    #[test]
    fn view_projection_maps_the_eye_to_the_frustum_centre() {
        let camera = Camera::new(Vec3::new(8.0, 70.0, -8.0), 16.0 / 9.0);
        // A point ahead on the view axis projects to the centre of the frustum.
        let ahead = camera.position + camera.forward() * 10.0;
        let clip = camera.view_projection() * ahead.extend(1.0);
        approx(clip.x, 0.0);
        approx(clip.y, 0.0);
        assert!(clip.w > 0.0);
    }

    #[test]
    fn degenerate_aspect_is_ignored() {
        let mut camera = Camera::new(Vec3::ZERO, 2.0);
        camera.set_aspect(0.0);
        approx(camera.aspect, 2.0);
        camera.set_aspect(f32::NAN);
        approx(camera.aspect, 2.0);
        camera.set_aspect(1.5);
        approx(camera.aspect, 1.5);
    }
}
