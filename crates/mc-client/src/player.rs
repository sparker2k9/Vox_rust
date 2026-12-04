//! First-person fly controller and the per-tick state that goes on the
//! wire.
//!
//! C1 has no physics: the player flies. There is no collision, gravity or
//! ground snapping; that is a documented milestone gap. What this module
//! does own is the part that must be deterministic and testable — mapping
//! key state and mouse deltas to a new position/orientation at a fixed
//! tick rate, and tracking whether the position actually changed so a
//! movement packet is only sent when it should be.

use glam::{DVec3, Vec3};

/// Horizontal fly speed in blocks per second (sprint doubles it).
pub const FLY_SPEED: f64 = 10.9;
/// Vertical fly speed in blocks per second.
pub const FLY_VERTICAL: f64 = 7.0;
/// Radians of yaw per pixel of mouse movement.
pub const MOUSE_SENSITIVITY: f32 = 0.0022;

/// Which movement keys are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub forward: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub sprint: bool,
}

/// Player position, orientation and movement state.
#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub position: DVec3,
    /// Degrees, wrapped to `-180..180`, matching the wire format.
    pub yaw: f32,
    /// Degrees, clamped to ±90.
    pub pitch: f32,
    /// Last position sent to the server, for change detection.
    last_sent: DVec3,
    last_sent_rotation: (f32, f32),
}

impl Player {
    pub fn new(position: DVec3) -> Player {
        Player {
            position,
            yaw: 0.0,
            pitch: 0.0,
            last_sent: position,
            last_sent_rotation: (0.0, 0.0),
        }
    }

    /// Applies a mouse delta in pixels (raw, unscaled).
    ///
    /// The player's forward is `(-sin yaw, 0, -cos yaw)`, so *positive* yaw
    /// turns toward -X (left). A rightward mouse motion must therefore
    /// *decrease* yaw to turn the view right.
    pub fn look(&mut self, delta_x: f64, delta_y: f64) {
        self.yaw = wrap_degrees(
            self.yaw - delta_x as f32 * MOUSE_SENSITIVITY * 180.0 / std::f32::consts::PI,
        );
        self.pitch = (self.pitch
            - delta_y as f32 * MOUSE_SENSITIVITY * 180.0 / std::f32::consts::PI)
            .clamp(-89.9, 89.9);
    }

    /// Unit forward vector in the camera's convention (yaw 0 faces -Z).
    pub fn forward(&self) -> Vec3 {
        let yaw = self.yaw.to_radians();
        let pitch = self.pitch.to_radians();
        let (sin_yaw, cos_yaw) = yaw.sin_cos();
        let (sin_pitch, cos_pitch) = pitch.sin_cos();
        Vec3::new(-sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch)
    }

    /// Horizontal forward, used for WASD movement so looking up/down does
    /// not slow the player down.
    fn forward_flat(&self) -> DVec3 {
        let yaw = self.yaw.to_radians() as f64;
        DVec3::new(-yaw.sin(), 0.0, -yaw.cos())
    }

    fn right_flat(&self) -> DVec3 {
        let yaw = self.yaw.to_radians() as f64;
        DVec3::new(yaw.cos(), 0.0, -yaw.sin())
    }

    /// Advances one tick of `dt` seconds with the given keys held.
    pub fn tick(&mut self, keys: Keys, dt: f64) {
        let mut wish = DVec3::ZERO;
        let forward = self.forward_flat();
        let right = self.right_flat();
        if keys.forward {
            wish += forward;
        }
        if keys.back {
            wish -= forward;
        }
        if keys.right {
            wish += right;
        }
        if keys.left {
            wish -= right;
        }
        if wish.length_squared() > 1e-12 {
            wish = wish.normalize();
        }
        let speed = if keys.sprint {
            FLY_SPEED * 2.0
        } else {
            FLY_SPEED
        };
        self.position += wish * speed * dt;
        if keys.up {
            self.position.y += FLY_VERTICAL * dt;
        }
        if keys.down {
            self.position.y -= FLY_VERTICAL * dt;
        }
    }

    /// Whether position or rotation changed enough to send a packet.
    ///
    /// Vanilla sends position at every tick while moving and only on
    /// change when idle; this mirrors that without a full physics step.
    pub fn needs_update(&self) -> bool {
        self.position.distance_squared(self.last_sent) > 1e-8
            || self.last_sent_rotation != (self.yaw, self.pitch)
    }

    /// Records that the current state was sent.
    pub fn mark_sent(&mut self) {
        self.last_sent = self.position;
        self.last_sent_rotation = (self.yaw, self.pitch);
    }

    /// Adopts a server teleport (position, then confirm).
    pub fn teleport(&mut self, position: DVec3, yaw: f32, pitch: f32) {
        self.position = position;
        self.yaw = yaw;
        self.pitch = pitch;
        self.last_sent = position;
        self.last_sent_rotation = (yaw, pitch);
    }
}

/// Wraps degrees into `-180..180`.
pub fn wrap_degrees(degrees: f32) -> f32 {
    let wrapped = (degrees + 180.0).rem_euclid(360.0) - 180.0;
    if wrapped == -180.0 {
        180.0
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn forward_matches_the_camera_convention() {
        let mut player = Player::new(DVec3::ZERO);
        assert!((player.forward() - Vec3::NEG_Z).length() < 1e-6);
        player.yaw = 90.0;
        assert!((player.forward() - Vec3::NEG_X).length() < 1e-5);
        player.yaw = 0.0;
        player.pitch = 90.0;
        assert!(player.forward().y > 0.99);
    }

    #[test]
    fn flying_forward_moves_along_negative_z() {
        let mut player = Player::new(DVec3::ZERO);
        player.tick(
            Keys {
                forward: true,
                ..Keys::default()
            },
            1.0,
        );
        approx(player.position.z, -FLY_SPEED);
        approx(player.position.y, 0.0);
    }

    #[test]
    fn diagonal_movement_is_normalised() {
        let mut player = Player::new(DVec3::ZERO);
        player.tick(
            Keys {
                forward: true,
                right: true,
                ..Keys::default()
            },
            1.0,
        );
        let distance = player.position.length();
        approx(distance, FLY_SPEED);
    }

    #[test]
    fn sprint_doubles_speed_and_verticals_use_their_own_rate() {
        let mut player = Player::new(DVec3::ZERO);
        player.tick(
            Keys {
                forward: true,
                sprint: true,
                ..Keys::default()
            },
            1.0,
        );
        approx(player.position.z, -FLY_SPEED * 2.0);

        let mut player = Player::new(DVec3::ZERO);
        player.tick(
            Keys {
                up: true,
                ..Keys::default()
            },
            1.0,
        );
        approx(player.position.y, FLY_VERTICAL);
    }

    #[test]
    fn mouse_right_turns_right() {
        // Forward is (-sin yaw, 0, -cos yaw): positive yaw turns left, so a
        // rightward mouse motion must decrease yaw.
        let mut player = Player::new(DVec3::ZERO);
        player.look(100.0, 0.0);
        let after_right = player.yaw;
        assert!(after_right < 0.0, "mouse right must decrease yaw");
        player.look(-100.0, 0.0);
        assert!(
            player.yaw > after_right,
            "mouse left must increase yaw"
        );
    }

    #[test]
    fn looking_wraps_yaw_and_clamps_pitch() {
        let mut player = Player::new(DVec3::ZERO);
        player.yaw = 179.0;
        player.look(1000.0, 0.0);
        assert!((-180.0..=180.0).contains(&player.yaw));
        player.look(0.0, 100_000.0);
        assert!(player.pitch <= 89.9);
        player.look(0.0, -200_000.0);
        assert!(player.pitch >= -89.9);
    }

    #[test]
    fn needs_update_tracks_position_and_rotation() {
        let mut player = Player::new(DVec3::ZERO);
        assert!(!player.needs_update());
        player.tick(
            Keys {
                forward: true,
                ..Keys::default()
            },
            0.05,
        );
        assert!(player.needs_update());
        player.mark_sent();
        assert!(!player.needs_update());
        player.yaw = 10.0;
        assert!(player.needs_update());
    }

    #[test]
    fn teleport_clears_pending_updates() {
        let mut player = Player::new(DVec3::ZERO);
        player.tick(
            Keys {
                forward: true,
                ..Keys::default()
            },
            0.05,
        );
        player.teleport(DVec3::new(1.0, 2.0, 3.0), 45.0, 10.0);
        assert!(!player.needs_update());
        assert_eq!(player.position, DVec3::new(1.0, 2.0, 3.0));
    }
}
