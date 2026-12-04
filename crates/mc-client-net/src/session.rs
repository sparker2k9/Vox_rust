//! The login → configuration → play state machine and the play-state
//! packet surface.
//!
//! Every state transition is logged with `tracing` so a run can be
//! followed from the console. Packet layouts reuse `mc-protocol`; this
//! crate adds no new wire formats beyond the ones the server side
//! already exercises, except the serverbound action encoders below,
//! whose layouts are documented inline and tested against decode
//! round-trips.

use std::net::SocketAddr;

use mc_core::uuid::Uuid;
use mc_protocol::async_codec::{send_frame, AsyncFrameReader};
use mc_protocol::codec::FrameCodec;
use mc_protocol::cursor::{PacketCursor, PacketWriter};
use mc_protocol::framing::PacketFrame;
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use mc_protocol::play::PlayerPositionSync;
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

use crate::error::{ClientError, Result};

/// The protocol number this client speaks (26.3).
pub const PROTOCOL_VERSION: i32 = 777;

/// How to join a server.
#[derive(Clone, Debug)]
pub struct JoinOptions {
    /// `host:port` of the server.
    pub server: String,
    /// Player name (1–16 ASCII alphanumerics/underscore).
    pub username: String,
    /// Client view distance sent in Client Information (2–32).
    pub view_distance: i8,
    /// Locale string.
    pub locale: String,
}

impl JoinOptions {
    pub fn new(server: impl Into<String>, username: impl Into<String>) -> Self {
        JoinOptions {
            server: server.into(),
            username: username.into(),
            view_distance: 8,
            locale: "en_us".to_string(),
        }
    }
}

/// A connection that has completed login and configuration and is now in
/// the play state.
pub struct PlaySession {
    reader: AsyncFrameReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    codec: FrameCodec,
    /// Entity id from the play Login packet.
    pub entity_id: i32,
    /// Server-advertised view distance (chunks).
    pub view_distance: i32,
    /// The dimension the player spawned in.
    pub dimension: String,
    /// Game mode id (0 survival, 1 creative, ...).
    pub game_mode: i32,
    /// Latest serverbound sequence id for block actions.
    next_sequence: i32,
}

/// What a successful join produced.
pub struct Joined {
    pub session: PlaySession,
    /// The play Login packet, fully decoded.
    pub login: mc_protocol::play::PlayLogin,
}

impl PlaySession {
    /// Reads the next play-state frame. `UnexpectedEof` means the server
    /// closed the connection.
    pub async fn read_frame(&mut self) -> std::io::Result<PacketFrame> {
        self.reader.read_frame().await
    }

    /// Sends one packet in the play state.
    pub async fn send(&mut self, id: i32, body: &[u8]) -> std::io::Result<()> {
        send_frame(&mut self.writer, &self.codec, id, body).await
    }

    /// Allocates the next action sequence id.
    pub fn next_sequence(&mut self) -> i32 {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        sequence
    }

    /// Confirms a teleport, echoing the resulting position and rotation
    /// (26.3 shape).
    pub async fn confirm_teleport(&mut self, sync: &PlayerPositionSync) -> std::io::Result<()> {
        let mut w = PacketWriter::new();
        w.varint(sync.teleport_id)
            .f64(sync.x)
            .f64(sync.y)
            .f64(sync.z)
            .f32(sync.yaw)
            .f32(sync.pitch);
        self.send(pid::CONFIRM_TELEPORTATION, &w.finish()).await
    }

    /// Sends the player's position and rotation.
    pub async fn send_position_rotation(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> std::io::Result<()> {
        let mut w = PacketWriter::new();
        w.f64(x)
            .f64(y)
            .f64(z)
            .f32(yaw)
            .f32(pitch)
            .u8(u8::from(on_ground));
        self.send(pid::SET_POSITION_ROTATION, &w.finish()).await
    }

    /// Answers a clientbound Keep Alive.
    pub async fn keep_alive_reply(&mut self, id: i64) -> std::io::Result<()> {
        let body = mc_protocol::configuration::keepalive::encode_keep_alive(id);
        self.send(pid::KEEP_ALIVE_REPLY, &body).await
    }

    /// Answers a play-state Ping Request with a Pong echoing the payload.
    pub async fn pong(&mut self, body: &[u8]) -> std::io::Result<()> {
        self.send(pid::PONG, body).await
    }

    /// Reports the desired chunks-per-tick after a Chunk Batch Finished.
    pub async fn chunk_batch_received(&mut self, chunks_per_tick: f32) -> std::io::Result<()> {
        let mut w = PacketWriter::new();
        w.f32(chunks_per_tick);
        self.send(pid::CHUNK_BATCH_RECEIVED, &w.finish()).await
    }

    /// Emits Client Tick End (the server gates movement validation on it).
    pub async fn client_tick_end(&mut self) -> std::io::Result<()> {
        self.send(pid::CLIENT_TICK_END, &[]).await
    }

    /// Tells the server the player finished loading terrain.
    pub async fn player_loaded(&mut self) -> std::io::Result<()> {
        self.send(pid::PLAYER_LOADED, &[]).await
    }

    /// Starts digging a block (`status` 0 = started, 1 = cancelled,
    /// 2 = finished; this client uses 0 for an instant break).
    pub async fn player_action(
        &mut self,
        status: i32,
        x: i32,
        y: i32,
        z: i32,
        face: i32,
    ) -> std::io::Result<()> {
        let sequence = self.next_sequence();
        let body = encode_player_action(status, x, y, z, face, sequence);
        self.send(pid::PLAYER_ACTION, &body).await
    }

    /// Uses the held item on a block face at the given cursor offset.
    pub async fn use_item_on(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        face: i32,
        cursor: [f32; 3],
    ) -> std::io::Result<()> {
        let sequence = self.next_sequence();
        let body = encode_use_item_on(x, y, z, face, cursor, sequence);
        self.send(pid::USE_ITEM_ON, &body).await
    }

    /// Places an item into a creative inventory slot.
    pub async fn set_creative_slot(&mut self, slot: i32, item_id: i32) -> std::io::Result<()> {
        let body = encode_creative_slot(slot, item_id);
        self.send(pid::SET_CREATIVE_SLOT, &body).await
    }

    /// Changes the held hotbar slot.
    pub async fn set_held_slot(&mut self, slot: i32) -> std::io::Result<()> {
        let mut w = PacketWriter::new();
        w.i16(slot as i16);
        self.send(pid::SET_HELD_ITEM_SB, &w.finish()).await
    }

    /// Re-sends Client Information (e.g. after the view distance changed).
    pub async fn send_client_information(
        &mut self,
        view_distance: i8,
        locale: &str,
    ) -> std::io::Result<()> {
        let body = encode_client_information(view_distance, locale);
        self.send(cid::CLIENT_INFORMATION, &body).await
    }

    /// Politely closes the socket.
    pub async fn close(mut self) {
        let _ = self.writer.shutdown().await;
    }
}

/// Encodes a Player Action payload.
///
/// `[status: VarInt][packed position: Long][face: VarInt][sequence: VarInt]`
/// where the packed position is `BlockPos.asLong`: x in bits 38.., z in
/// bits 12.., y in bits 0..12 (each sign-masked).
pub fn encode_player_action(
    status: i32,
    x: i32,
    y: i32,
    z: i32,
    face: i32,
    sequence: i32,
) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.varint(status)
        .i64(pack_block_pos(x, y, z))
        .varint(face)
        .varint(sequence);
    w.finish()
}

/// Encodes a Use Item On payload.
///
/// `[hand: VarInt][packed position: Long][face: VarInt][cursor x/y/z:
/// Float][inside block: Boolean][world border hit: Boolean][sequence:
/// VarInt]`.
pub fn encode_use_item_on(
    x: i32,
    y: i32,
    z: i32,
    face: i32,
    cursor: [f32; 3],
    sequence: i32,
) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.varint(0) // main hand
        .i64(pack_block_pos(x, y, z))
        .varint(face)
        .f32(cursor[0])
        .f32(cursor[1])
        .f32(cursor[2])
        .bool(false) // inside block
        .bool(false) // world border hit
        .varint(sequence);
    w.finish()
}

/// Encodes Set Creative Mode Slot: `[slot: Short][count: VarInt][item id:
/// VarInt]` for a simple item without components.
pub fn encode_creative_slot(slot: i32, item_id: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.i16(slot as i16).varint(1).varint(item_id);
    w.finish()
}

/// Encodes Client Information.
pub fn encode_client_information(view_distance: i8, locale: &str) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.string(locale)
        .i8(view_distance)
        .varint(0) // chat mode: enabled
        .bool(true) // chat colors
        .u8(0x7F) // all skin parts
        .varint(1) // main hand: right
        .bool(false) // text filtering
        .bool(true) // allow server listings
        .varint(0); // particle status: all
    w.finish()
}

/// Packs a block position the way `BlockPos.asLong` does.
pub fn pack_block_pos(x: i32, y: i32, z: i32) -> i64 {
    ((x as i64 & 0x3FF_FFFF) << 38) | ((z as i64 & 0x3FF_FFFF) << 12) | (y as i64 & 0xFFF)
}

/// Unpacks a `BlockPos.asLong` value.
pub fn unpack_block_pos(packed: i64) -> (i32, i32, i32) {
    let x = (packed >> 38) as i32;
    let y = ((packed & 0xFFF) as i32) << 20 >> 20; // sign-extend 12 bits
    let z = ((packed << 26) >> 38) as i32;
    (x, y, z)
}

/// Connects and drives login + configuration, returning a play session.
pub async fn join(options: &JoinOptions) -> Result<Joined> {
    let addr: SocketAddr = options
        .server
        .to_socket_addrs()
        .map_err(ClientError::Io)?
        .next()
        .ok_or_else(|| ClientError::Protocol(format!("no address for {:?}", options.server)))?;

    tracing::info!(server = %addr, name = %options.username, "connecting");
    let stream = TcpStream::connect(addr).await.map_err(ClientError::Io)?;
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    let mut reader = AsyncFrameReader::new(read_half);
    let mut writer = write_half;
    let mut codec = FrameCodec::new();

    // Handshake: protocol 777, next state = login.
    let handshake = Handshake {
        protocol_version: PROTOCOL_VERSION,
        server_address: options.server.clone(),
        server_port: addr.port(),
        next_state: NextState::Login,
    };
    send_frame(
        &mut writer,
        &codec,
        mc_protocol::framing::handshake_ids::INTENTION,
        &handshake.encode_body(),
    )
    .await?;
    tracing::debug!("handshake sent");

    // Login Start.
    let mut start = PacketWriter::new();
    start.string(&options.username);
    start.bytes(&Uuid::offline_player_uuid(&options.username).as_bytes());
    send_frame(&mut writer, &codec, lid::LOGIN_START, &start.finish()).await?;
    tracing::info!(name = %options.username, "login start sent");

    // Login state.
    loop {
        let frame = reader.read_frame().await?;
        match frame.id {
            lid::SET_COMPRESSION => {
                let threshold = PacketCursor::new(&frame.body).varint().unwrap_or(256);
                tracing::info!(threshold, "compression enabled");
                codec.set_compression(threshold);
                reader.codec().set_compression(threshold);
            }
            lid::LOGIN_SUCCESS => {
                let _ = decode_login_success(&frame.body)?;
                tracing::info!("login success; acknowledging");
                send_frame(&mut writer, &codec, lid::LOGIN_ACKNOWLEDGED, &[]).await?;
                break;
            }
            lid::DISCONNECT => {
                let reason = mc_protocol::login::decode_disconnect_text(&frame.body)
                    .unwrap_or_else(|| "(no reason given)".to_string());
                return Err(ClientError::Disconnected(reason));
            }
            other => {
                tracing::debug!(id = other, "ignoring login packet");
            }
        }
    }

    // Configuration state. Client Information goes first, exactly like the
    // vanilla client.
    send_frame(
        &mut writer,
        &codec,
        cid::CLIENT_INFORMATION,
        &encode_client_information(options.view_distance, &options.locale),
    )
    .await?;
    tracing::info!("configuration: client information sent");

    loop {
        let frame = reader.read_frame().await?;
        match frame.id {
            cid::PLUGIN_MESSAGE => {
                if let Ok(message) = mc_protocol::configuration::PluginMessage::decode(
                    PacketCursor::new(&frame.body),
                ) {
                    let brand = mc_protocol::configuration::decode_brand(&message.data);
                    tracing::debug!(channel = %message.channel, brand = ?brand, "configuration plugin message");
                }
            }
            cid::SELECT_KNOWN_PACKS => {
                // Echo back the packs we recognize; unknown packs are
                // dropped, which makes the server send full registry data.
                let known = decode_select_known_packs(&frame.body);
                let ours: Vec<mc_protocol::configuration::KnownPack> = known
                    .into_iter()
                    .filter(|pack| pack.namespace == "minecraft" && pack.id == "core")
                    .collect();
                tracing::info!(packs = ours.len(), "known packs selected");
                let mut w = PacketWriter::new();
                w.varint(ours.len() as i32);
                for pack in &ours {
                    w.string(&pack.namespace)
                        .string(&pack.id)
                        .string(&pack.version);
                }
                send_frame(&mut writer, &codec, cid::KNOWN_PACKS, &w.finish()).await?;
            }
            cid::KEEP_ALIVE => {
                send_frame(&mut writer, &codec, cid::KEEP_ALIVE_REPLY, &frame.body).await?;
            }
            cid::PING => {
                send_frame(&mut writer, &codec, cid::PONG, &frame.body).await?;
            }
            cid::FINISH_CONFIGURATION => {
                tracing::info!("configuration finished; acknowledging and entering play");
                send_frame(&mut writer, &codec, cid::ACKNOWLEDGE_FINISH, &[]).await?;
                break;
            }
            cid::DISCONNECT => {
                let reason = mc_protocol::configuration::disconnect::decode_reason(&frame.body)
                    .unwrap_or_else(|| "(no reason given)".to_string());
                return Err(ClientError::Disconnected(reason));
            }
            other => {
                tracing::debug!(
                    id = other,
                    len = frame.body.len(),
                    "ignoring configuration packet"
                );
            }
        }
    }

    // Play state: the first packet must be the play Login.
    loop {
        let frame = reader.read_frame().await?;
        match frame.id {
            pid::LOGIN => {
                let login = mc_protocol::play::PlayLogin::decode(PacketCursor::new(&frame.body))
                    .map_err(|e| ClientError::Protocol(format!("play login: {e}")))?;
                tracing::info!(
                    entity_id = login.entity_id,
                    dimension = %login.dimension_name,
                    view_distance = login.view_distance,
                    game_mode = login.game_mode,
                    "play login"
                );
                return Ok(Joined {
                    session: PlaySession {
                        reader,
                        writer,
                        codec,
                        entity_id: login.entity_id,
                        view_distance: login.view_distance,
                        dimension: login.dimension_name.clone(),
                        game_mode: login.game_mode,
                        next_sequence: 1,
                    },
                    login,
                });
            }
            pid::DISCONNECT => {
                let reason = mc_protocol::configuration::disconnect::decode_reason(&frame.body)
                    .unwrap_or_else(|| "(no reason given)".to_string());
                return Err(ClientError::Disconnected(reason));
            }
            pid::BUNDLE_DELIMITER => {
                tracing::trace!("bundle delimiter before play login");
            }
            other => {
                tracing::debug!(id = other, "ignoring packet before play login");
            }
        }
    }
}

/// Decodes Login Success into (uuid, name, property count).
fn decode_login_success(body: &[u8]) -> Result<(Uuid, String, usize)> {
    let mut c = PacketCursor::new(body);
    let uuid = Uuid::from_bytes(
        c.bytes(16)
            .map_err(|e| ClientError::Protocol(format!("login success uuid: {e}")))?
            .try_into()
            .expect("16 bytes"),
    );
    let name = c
        .string()
        .map_err(|e| ClientError::Protocol(format!("login success name: {e}")))?;
    let count = c
        .varint()
        .map_err(|e| ClientError::Protocol(format!("login success properties: {e}")))?;
    Ok((uuid, name, count.max(0) as usize))
}

/// Decodes the server's known-packs list, ignoring malformed entries.
fn decode_select_known_packs(body: &[u8]) -> Vec<mc_protocol::configuration::KnownPack> {
    let mut c = PacketCursor::new(body);
    let Ok(count) = c.varint() else {
        return Vec::new();
    };
    let mut packs = Vec::new();
    for _ in 0..count.max(0) {
        let (Ok(namespace), Ok(id), Ok(version)) = (c.string(), c.string(), c.string()) else {
            break;
        };
        packs.push(mc_protocol::configuration::KnownPack {
            namespace,
            id,
            version,
        });
    }
    packs
}

use std::net::ToSocketAddrs;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_pos_round_trips_through_packing() {
        for &(x, y, z) in &[
            (0, 0, 0),
            (8, -64, 8),
            (-1, 319, -1),
            (29_999_999, 2047, -29_999_999),
            (-33_554_432, -2048, 33_554_431),
        ] {
            assert_eq!(unpack_block_pos(pack_block_pos(x, y, z)), (x, y, z));
        }
    }

    #[test]
    fn player_action_layout_matches_server_decoder() {
        let body = encode_player_action(0, 10, -60, -7, 3, 42);
        let mut c = PacketCursor::new(&body);
        assert_eq!(c.varint().unwrap(), 0);
        let packed = c.i64().unwrap();
        assert_eq!(c.varint().unwrap(), 3);
        assert_eq!(c.varint().unwrap(), 42);
        assert!(c.is_empty());
        assert_eq!(unpack_block_pos(packed), (10, -60, -7));
    }

    #[test]
    fn use_item_on_layout_round_trips() {
        let body = encode_use_item_on(1, 2, 3, 1, [0.25, 0.5, 0.75], 9);
        let mut c = PacketCursor::new(&body);
        assert_eq!(c.varint().unwrap(), 0, "main hand");
        let packed = c.i64().unwrap();
        assert_eq!(c.varint().unwrap(), 1, "face");
        assert_eq!(c.f32().unwrap(), 0.25);
        assert_eq!(c.f32().unwrap(), 0.5);
        assert_eq!(c.f32().unwrap(), 0.75);
        assert!(!c.bool().unwrap());
        assert!(!c.bool().unwrap());
        assert_eq!(c.varint().unwrap(), 9);
        assert!(c.is_empty());
        assert_eq!(unpack_block_pos(packed), (1, 2, 3));
    }

    #[test]
    fn creative_slot_layout_matches_server_decoder() {
        let body = encode_creative_slot(36, 10);
        let mut c = PacketCursor::new(&body);
        assert_eq!(c.i16().unwrap(), 36);
        assert_eq!(c.varint().unwrap(), 1, "count");
        assert_eq!(c.varint().unwrap(), 10, "item id");
        assert!(c.is_empty());
    }

    #[test]
    fn client_information_matches_configuration_decoder() {
        let body = encode_client_information(12, "en_us");
        let decoded =
            mc_protocol::configuration::ClientInformation::decode(PacketCursor::new(&body))
                .unwrap();
        assert_eq!(decoded.locale, "en_us");
        assert_eq!(decoded.view_distance, 12);
        assert_eq!(decoded.chat_mode, 0);
        assert!(decoded.chat_colors);
        assert_eq!(decoded.displayed_skin_parts, 0x7F);
        assert_eq!(decoded.main_hand, 1);
        assert!(!decoded.text_filtering);
        assert!(decoded.allow_server_listings);
        assert_eq!(decoded.particle_status, 0);
    }
}
