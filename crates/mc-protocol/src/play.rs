//! Play-state packets needed to spawn a player in a void world (26.3,
//! protocol 777). The play Login codec is verified by re-encoding the
//! captured vanilla packet byte-for-byte; see docs/m2-differences.md.

use crate::cursor::{PacketCursor, PacketWriter};
use crate::error::{Error, Result};

/// Game event 13: the client starts showing the loading terrain screen
/// and waits for chunks.
pub const GAME_EVENT_START_WAITING_FOR_CHUNKS: u8 = 13;

/// Clientbound Play Login — the full 26.3 field list (21 fields). The
/// server decodes the replayed packet to substitute configured values
/// (view distance, gamemode) and re-encodes it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayLogin {
    pub entity_id: i32,
    pub is_hardcore: bool,
    pub dimension_names: Vec<String>,
    pub max_players: i32,
    pub view_distance: i32,
    pub simulation_distance: i32,
    pub reduced_debug_info: bool,
    pub enable_respawn_screen: bool,
    pub do_limited_crafting: bool,
    pub dimension_type_id: i32,
    pub dimension_name: String,
    pub hashed_seed: i64,
    pub game_mode: i32,
    pub previous_game_mode: i32,
    pub is_debug: bool,
    pub is_flat: bool,
    pub has_death_location: bool,
    pub death_dimension_name: Option<String>,
    pub death_location: Option<i64>, // packed position
    pub portal_cooldown: i32,
    pub sea_level: i32,
    pub online_mode: bool,
    pub enforces_secure_chat: bool,
}

impl PlayLogin {
    pub fn decode(mut payload: PacketCursor<'_>) -> Result<PlayLogin> {
        let entity_id = payload.i32().map_err(Error::from)?;
        let is_hardcore = payload.bool().map_err(Error::from)?;
        let count = payload.varint().map_err(Error::from)?;
        let count = usize::try_from(count).map_err(|_| Error::InvalidUtf8)?;
        let mut dimension_names = Vec::with_capacity(count.min(16));
        for _ in 0..count {
            dimension_names.push(payload.string().map_err(Error::from)?);
        }
        let max_players = payload.varint().map_err(Error::from)?;
        let view_distance = payload.varint().map_err(Error::from)?;
        let simulation_distance = payload.varint().map_err(Error::from)?;
        let reduced_debug_info = payload.bool().map_err(Error::from)?;
        let enable_respawn_screen = payload.bool().map_err(Error::from)?;
        let do_limited_crafting = payload.bool().map_err(Error::from)?;
        let dimension_type_id = payload.varint().map_err(Error::from)?;
        let dimension_name = payload.string().map_err(Error::from)?;
        let hashed_seed = payload.i64().map_err(Error::from)?;
        let game_mode = payload.varint().map_err(Error::from)?;
        let previous_game_mode = payload.varint().map_err(Error::from)?;
        let is_debug = payload.bool().map_err(Error::from)?;
        let is_flat = payload.bool().map_err(Error::from)?;
        let has_death_location = payload.bool().map_err(Error::from)?;
        let (death_dimension_name, death_location) = if has_death_location {
            let dim = payload.string().map_err(Error::from)?;
            let packed = payload.i64().map_err(Error::from)?;
            (Some(dim), Some(packed))
        } else {
            (None, None)
        };
        let portal_cooldown = payload.varint().map_err(Error::from)?;
        let sea_level = payload.varint().map_err(Error::from)?;
        let online_mode = payload.bool().map_err(Error::from)?;
        let enforces_secure_chat = payload.bool().map_err(Error::from)?;
        Ok(PlayLogin {
            entity_id,
            is_hardcore,
            dimension_names,
            max_players,
            view_distance,
            simulation_distance,
            reduced_debug_info,
            enable_respawn_screen,
            do_limited_crafting,
            dimension_type_id,
            dimension_name,
            hashed_seed,
            game_mode,
            previous_game_mode,
            is_debug,
            is_flat,
            has_death_location,
            death_dimension_name,
            death_location,
            portal_cooldown,
            sea_level,
            online_mode,
            enforces_secure_chat,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.i32(self.entity_id);
        w.bool(self.is_hardcore);
        w.varint(self.dimension_names.len() as i32);
        for name in &self.dimension_names {
            w.string(name);
        }
        w.varint(self.max_players)
            .varint(self.view_distance)
            .varint(self.simulation_distance)
            .bool(self.reduced_debug_info)
            .bool(self.enable_respawn_screen)
            .bool(self.do_limited_crafting)
            .varint(self.dimension_type_id)
            .string(&self.dimension_name)
            .i64(self.hashed_seed)
            .varint(self.game_mode)
            .varint(self.previous_game_mode)
            .bool(self.is_debug)
            .bool(self.is_flat)
            .bool(self.has_death_location);
        if self.has_death_location {
            if let Some(dim) = &self.death_dimension_name {
                w.string(dim);
            }
            if let Some(packed) = self.death_location {
                w.i64(packed);
            }
        }
        w.varint(self.portal_cooldown)
            .varint(self.sea_level)
            .bool(self.online_mode)
            .bool(self.enforces_secure_chat);
        w.finish()
    }
}

/// Clientbound Synchronize Player Position (the spawn teleport). The
/// 26.3 serverbound confirmation echoes the resulting position/rotation.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerPositionSync {
    pub teleport_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub flags: i32,
}

impl PlayerPositionSync {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.varint(self.teleport_id)
            .f64(self.x)
            .f64(self.y)
            .f64(self.z)
            .f64(self.velocity_x)
            .f64(self.velocity_y)
            .f64(self.velocity_z)
            .f32(self.yaw)
            .f32(self.pitch)
            .i32(self.flags);
        w.finish()
    }

    pub fn decode(mut payload: PacketCursor<'_>) -> Result<PlayerPositionSync> {
        Ok(PlayerPositionSync {
            teleport_id: payload.varint().map_err(Error::from)?,
            x: payload.f64().map_err(Error::from)?,
            y: payload.f64().map_err(Error::from)?,
            z: payload.f64().map_err(Error::from)?,
            velocity_x: payload.f64().map_err(Error::from)?,
            velocity_y: payload.f64().map_err(Error::from)?,
            velocity_z: payload.f64().map_err(Error::from)?,
            yaw: payload.f32().map_err(Error::from)?,
            pitch: payload.f32().map_err(Error::from)?,
            flags: payload.i32().map_err(Error::from)?,
        })
    }
}

/// Serverbound Confirm Teleportation — 26.3 echoes the resulting
/// position and rotation after the teleport ID.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConfirmTeleportation {
    pub teleport_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

impl ConfirmTeleportation {
    pub fn decode(mut payload: PacketCursor<'_>) -> Result<ConfirmTeleportation> {
        Ok(ConfirmTeleportation {
            teleport_id: payload.varint().map_err(Error::from)?,
            x: payload.f64().map_err(Error::from)?,
            y: payload.f64().map_err(Error::from)?,
            z: payload.f64().map_err(Error::from)?,
            yaw: payload.f32().map_err(Error::from)?,
            pitch: payload.f32().map_err(Error::from)?,
        })
    }
}

/// Clientbound Player Abilities (flags + speeds). The captured creative
/// value is 0x0D (invulnerable | allow flying | instant build).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerAbilities {
    pub flags: u8,
    pub flying_speed: f32,
    pub field_of_view_modifier: f32,
}

impl PlayerAbilities {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.u8(self.flags)
            .f32(self.flying_speed)
            .f32(self.field_of_view_modifier);
        w.finish()
    }
}

/// Serverbound Set Player Position and Rotation (sent by the client after
/// confirming a teleport).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SetPositionRotation {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    /// Bit 0 = on ground, bit 1 = horizontal collision.
    pub flags: u8,
}

impl SetPositionRotation {
    pub fn decode(mut payload: PacketCursor<'_>) -> Result<SetPositionRotation> {
        Ok(SetPositionRotation {
            x: payload.f64().map_err(Error::from)?,
            y: payload.f64().map_err(Error::from)?,
            z: payload.f64().map_err(Error::from)?,
            yaw: payload.f32().map_err(Error::from)?,
            pitch: payload.f32().map_err(Error::from)?,
            flags: payload.u8().map_err(Error::from)?,
        })
    }
}

/// Simple clientbound single-value packets used at spawn.
pub mod simple {
    use crate::cursor::PacketWriter;

    pub fn set_center_chunk(x: i32, z: i32) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.varint(x).varint(z);
        w.finish()
    }

    pub fn game_event(event: u8, value: f32) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.u8(event).f32(value);
        w.finish()
    }

    pub fn set_held_item(slot: i32) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.varint(slot);
        w.finish()
    }

    pub fn player_abilities(flags: u8) -> Vec<u8> {
        // Creative defaults captured from vanilla: speed 0.05, FOV 0.1.
        let mut w = PacketWriter::new();
        w.u8(flags).f32(0.05).f32(0.1);
        w.finish()
    }

    pub fn update_time(world_age: i64, day_time: i64) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.i64(world_age).i64(day_time);
        w.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The play Login packet captured from the user's vanilla 26.3
    /// server (void superflat, view distance 5, creative).
    const CAPTURED_LOGIN_HEX: &str = "32000000010003136d696e6563726166743a6f766572776f726c64116d696e6563726166743a7468655f656e64146d696e6563726166743a7468655f6e657468657205050500010000136d696e6563726166743a6f766572776f726c64cb67c9becc0bb7a8010000010000c1ffffff0f0000";

    #[test]
    fn play_login_round_trips_captured_bytes() {
        let hex = CAPTURED_LOGIN_HEX;
        let bytes: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        // Skip the packet id varint (0x32).
        let decoded = PlayLogin::decode(PacketCursor::new(&bytes[1..])).unwrap();
        assert_eq!(decoded.entity_id, 1);
        assert!(!decoded.is_hardcore);
        assert_eq!(decoded.dimension_names.len(), 3);
        assert_eq!(decoded.dimension_names[0], "minecraft:overworld");
        assert_eq!(decoded.game_mode, 1); // creative
        assert_eq!(decoded.view_distance, 5);
        assert_eq!(decoded.simulation_distance, 5);
        assert!(!decoded.has_death_location);
        assert!(!decoded.online_mode);
        // Re-encoding (with the id byte) must reproduce the capture
        // byte-for-byte.
        let mut re = decoded.encode();
        re.insert(0, 0x32);
        assert_eq!(re, bytes);
    }

    #[test]
    fn position_sync_encode() {
        let sync = PlayerPositionSync {
            teleport_id: 1,
            x: 8.5,
            y: -64.0,
            z: 8.5,
            velocity_x: 0.0,
            velocity_y: 0.0,
            velocity_z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        };
        let encoded = sync.encode();
        assert_eq!(encoded[0], 0x01);
        assert_eq!(encoded.len(), 1 + 8 * 6 + 4 * 2 + 4);
    }

    #[test]
    fn confirm_teleportation_decode() {
        // 26.3 shape: id + x + y + z + yaw + pitch.
        let mut w = PacketWriter::new();
        w.varint(1).f64(8.5).f64(-64.0).f64(8.5).f32(0.0).f32(0.0);
        let decoded = ConfirmTeleportation::decode(PacketCursor::new(&w.finish())).unwrap();
        assert_eq!(decoded.teleport_id, 1);
        assert_eq!(decoded.x, 8.5);
        assert_eq!(decoded.y, -64.0);
    }
}
