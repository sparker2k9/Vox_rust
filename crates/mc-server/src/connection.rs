//! Per-connection protocol driver: login → configuration → play, plus
//! the status flow from Milestone 1.
//!
//! The state machine lives here; game data (registry contents, chunk
//! bytes) is replayed from the vanilla cache and never hardcoded.
//! Every unhandled packet is logged with its state, id and a hex
//! preview — never a crash.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::{timeout, Instant};

use mc_core::uuid::Uuid;
use mc_protocol::async_codec::{send_frame, AsyncFrameReader};
use mc_protocol::cursor::{PacketCursor, PacketWriter};
use mc_protocol::framing::PacketFrame;
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use mc_protocol::play::{ConfirmTeleportation, PlayLogin};
use mc_protocol::version::VersionInfo;

use crate::settings::Settings;
use crate::vanilla_cache::{ReplayPacket, VanillaCache};

/// Marker in the config replay bundle where the server must pause and
/// send its own Select Known Packs, then wait for the client's answer
/// (mirroring the captured vanilla flow).
pub const REPLAY_MARKER_KNOWN_PACKS: i32 = -1;
pub const REPLAY_MARKER_NAME: &str = "SELECT_KNOWN_PACKS";

/// Shared, read-only server state.
pub struct ServerContext {
    pub settings: Settings,
    pub version: Option<VersionInfo>,
    pub cache: VanillaCache,
    pub world: mc_world::World,
    pub registry: Arc<mc_data::DataRegistry>,
    pub interaction: mc_world::tracking::Interaction,
    /// Fan-out for block changes, so every connected player sees edits
    /// another player makes (the origin player included).
    pub updates: tokio::sync::broadcast::Sender<BlockChange>,
}

/// One block change broadcast to every connected play session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockChange {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub state: i32,
}

impl ServerContext {
    /// Creates the channel every session subscribes to.
    pub fn updates_channel() -> tokio::sync::broadcast::Sender<BlockChange> {
        tokio::sync::broadcast::channel(256).0
    }
}

/// Entry point after TCP accept.
pub async fn handle_connection(
    socket: tokio::net::TcpStream,
    peer: std::net::SocketAddr,
    ctx: Arc<ServerContext>,
) {
    let (read_half, write_half) = socket.into_split();
    let mut session = Session {
        peer,
        ctx: Arc::clone(&ctx),
        reader: AsyncFrameReader::new(read_half),
        write_half,
        player_name: String::new(),
        player_uuid: Uuid::NIL,
        client_view_distance: None,
        logged_tick_end: false,
        held_item: std::sync::Mutex::new("minecraft:grass_block".to_string()),
    };

    let handshake = match timeout(session.ctx.settings.packet_timeout, session.read_frame()).await {
        Ok(Ok(frame)) if frame.id == 0x00 => Handshake::decode(PacketCursor::new(&frame.body)),
        Ok(Ok(frame)) => {
            tracing::warn!(
                peer = %peer,
                state = "handshake",
                id = frame.id,
                "expected handshake"
            );
            return;
        }
        Ok(Err(e)) => {
            tracing::debug!(peer = %peer, error = %e, "handshake read failed");
            return;
        }
        Err(_) => {
            tracing::debug!(peer = %peer, "handshake timed out");
            return;
        }
    };
    let handshake = match handshake {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(peer = %peer, error = %e, "malformed handshake");
            return;
        }
    };
    tracing::info!(
        peer = %peer,
        protocol = handshake.protocol_version,
        address = %handshake.server_address,
        port = handshake.server_port,
        next = ?handshake.next_state,
        "handshake"
    );

    match handshake.next_state {
        NextState::Status => status_flow(&mut session).await,
        NextState::Login => login_flow(&mut session).await,
    }
}

/// One connection's mutable state.
pub struct Session {
    pub peer: std::net::SocketAddr,
    pub ctx: Arc<ServerContext>,
    pub reader: AsyncFrameReader<OwnedReadHalf>,
    pub write_half: OwnedWriteHalf,
    pub player_name: String,
    pub player_uuid: Uuid,
    pub client_view_distance: Option<i8>,
    pub logged_tick_end: bool,
    held_item: std::sync::Mutex<String>,
}

impl Session {
    /// The currently held item (best-effort tracking from creative slot
    /// packets; defaults to grass_block).
    pub fn held_item_name(&self) -> String {
        self.held_item.lock().expect("held item lock").clone()
    }

    /// Updates the tracked held item.
    pub fn set_held_item(&self, name: String) {
        *self.held_item.lock().expect("held item lock") = name;
    }
    async fn send(&mut self, id: i32, body: &[u8]) -> std::io::Result<()> {
        send_frame(&mut self.write_half, self.reader.codec(), id, body).await
    }

    async fn read_frame(&mut self) -> std::io::Result<PacketFrame> {
        self.reader.read_frame().await
    }

    /// Sends a configuration/play Disconnect (NBT text component) and
    /// closes the write side.
    async fn kick(&mut self, id: i32, reason: &str) {
        tracing::info!(peer = %self.peer, reason, "kicking client");
        let body = mc_protocol::configuration::disconnect::encode_reason(reason);
        if let Err(e) = self.send(id, &body).await {
            tracing::debug!(peer = %self.peer, error = %e, "disconnect write failed");
        }
        let _ = self.write_half.shutdown().await;
    }

    /// Sends a login Disconnect (JSON text component) and closes.
    async fn kick_login(&mut self, reason: &str) {
        tracing::info!(peer = %self.peer, reason, "kicking client (login)");
        let body = mc_protocol::login::LoginDisconnect::new(reason).encode();
        if let Err(e) = self.send(lid::DISCONNECT, &body).await {
            tracing::debug!(peer = %self.peer, error = %e, "disconnect write failed");
        }
        let _ = self.write_half.shutdown().await;
    }

    fn hex_preview(body: &[u8]) -> String {
        body.iter()
            .take(64)
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    }
}

/// The Milestone 1 status flow (server-list ping), unchanged on the wire.
async fn status_flow(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    loop {
        let frame = match timeout(settings.packet_timeout, session.read_frame()).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(e)) => {
                if e.kind() != std::io::ErrorKind::UnexpectedEof {
                    tracing::debug!(peer = %session.peer, error = %e, "status read failed");
                }
                return;
            }
            Err(_) => {
                tracing::debug!(peer = %session.peer, "status exchange timed out");
                return;
            }
        };

        match frame.id {
            0x00 => {
                let json = status_response_for(&session.ctx);
                if session.send(0x00, json.as_bytes()).await.is_err() {
                    return;
                }
            }
            0x01 => match mc_protocol::status::decode_ping(&frame.body) {
                Some(payload) => {
                    if session
                        .send(0x01, &mc_protocol::status::encode_pong(payload))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                None => {
                    tracing::warn!(peer = %session.peer, "malformed status ping");
                    return;
                }
            },
            other => {
                tracing::warn!(
                    peer = %session.peer,
                    state = "status",
                    id = other,
                    hex = %Session::hex_preview(&frame.body),
                    "unhandled packet"
                );
                return;
            }
        }
    }
}

/// Status response from the discovered version; without one, the client's
/// protocol is echoed so the server list still shows the server as
/// compatible.
pub fn status_response_for(ctx: &ServerContext) -> String {
    let (name, protocol) = match &ctx.version {
        Some(info) => (info.name.as_str(), info.protocol),
        None => ("Horizon", ctx.cache.protocol),
    };
    mc_protocol::status::status_response_json(
        name,
        protocol,
        0,
        ctx.settings.max_players,
        &ctx.settings.motd,
    )
    .unwrap_or_else(|_| "{}".to_string())
}

/// Login state: Login Start → (Set Compression) → Login Success → wait
/// for Login Acknowledged.
async fn login_flow(session: &mut Session) {
    let settings = session.ctx.settings.clone();

    let frame = match timeout(settings.packet_timeout, session.read_frame()).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(e)) => {
            tracing::debug!(peer = %session.peer, error = %e, "login read failed");
            return;
        }
        Err(_) => {
            session.kick_login("Login timed out").await;
            return;
        }
    };

    if frame.id != lid::LOGIN_START {
        tracing::warn!(
            peer = %session.peer,
            state = "login",
            id = frame.id,
            hex = %Session::hex_preview(&frame.body),
            "expected Login Start"
        );
        session.kick_login("Expected Login Start").await;
        return;
    }

    let start = match mc_protocol::login::LoginStart::decode(PacketCursor::new(&frame.body)) {
        Ok(start) => start,
        Err(e) => {
            tracing::warn!(peer = %session.peer, error = %e, "malformed Login Start");
            session.kick_login("Malformed Login Start").await;
            return;
        }
    };

    if settings.online_mode {
        // Explicit, deliberate rejection: online mode needs Mojang
        // session authentication, which is future work.
        tracing::warn!(
            peer = %session.peer,
            name = %start.name,
            "online mode is enabled but not implemented; rejecting (TODO)"
        );
        session
            .kick_login("Horizon: online mode is not implemented yet (offline mode only)")
            .await;
        return;
    }

    if !valid_player_name(&start.name) {
        tracing::warn!(peer = %session.peer, name = %start.name, "invalid player name");
        session.kick_login("Invalid player name").await;
        return;
    }

    session.player_name = start.name.clone();
    // Offline-mode UUID derivation, exactly like the vanilla server
    // (UUID.nameUUIDFromBytes("OfflinePlayer:" + name)).
    session.player_uuid = Uuid::offline_player_uuid(&start.name);

    tracing::info!(
        peer = %session.peer,
        name = %session.player_name,
        uuid = %session.player_uuid,
        "login start"
    );

    if settings.compression_threshold >= 0 {
        let compression = mc_protocol::login::SetCompression {
            threshold: settings.compression_threshold,
        };
        if session
            .send(lid::SET_COMPRESSION, &compression.encode())
            .await
            .is_err()
        {
            return;
        }
        session
            .reader
            .codec()
            .set_compression(settings.compression_threshold);
    }

    // Random per-login session id (the vanilla server sends one too).
    let mut rng = mc_core::random::JavaRandom::new(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as i64 ^ d.as_secs() as i64)
            .unwrap_or(0),
    );
    let session_id =
        ((rng.next_i64() as u128) << 64) | (rng.next_i64() as u128 & 0xFFFF_FFFF_FFFF_FFFF);
    let success = mc_protocol::login::LoginSuccess {
        uuid: session.player_uuid,
        name: session.player_name.clone(),
        properties: Vec::new(),
        session_id: Uuid::from_u128(session_id),
    };
    if session
        .send(lid::LOGIN_SUCCESS, &success.encode())
        .await
        .is_err()
    {
        return;
    }

    // Wait for Login Acknowledged.
    loop {
        let frame = match timeout(settings.packet_timeout, session.read_frame()).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(e)) => {
                tracing::debug!(peer = %session.peer, error = %e, "login ack read failed");
                return;
            }
            Err(_) => {
                session.kick_login("Login acknowledgement timed out").await;
                return;
            }
        };
        match frame.id {
            lid::LOGIN_ACKNOWLEDGED => {
                tracing::info!(
                    peer = %session.peer,
                    "login acknowledged; entering configuration"
                );
                configuration_flow(session).await;
                return;
            }
            0x01 => {
                // Encryption Response cannot be valid in offline mode.
                session
                    .kick_login("Encryption is not supported in offline mode")
                    .await;
                return;
            }
            0x02 | 0x04 => {
                // Login Plugin Response / Cookie Response: ignore.
                tracing::debug!(peer = %session.peer, id = frame.id, "ignored login packet");
            }
            other => {
                tracing::warn!(
                    peer = %session.peer,
                    state = "login",
                    id = other,
                    hex = %Session::hex_preview(&frame.body),
                    "unhandled packet"
                );
                session.kick_login("Unexpected packet during login").await;
                return;
            }
        }
    }
}

/// Whether the client has ticked at least once.
fn note_tick_end(session: &mut Session) {
    if !session.logged_tick_end {
        session.logged_tick_end = true;
        tracing::debug!(peer = %session.peer, "client tick end received");
    }
}

/// The vanilla-valid player name charset.
fn valid_player_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Configuration state: replay static packets, negotiate known packs,
/// send registry data + tags + finish, wait for the acknowledgement.
async fn configuration_flow(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    // Own the context for the duration: replay bundles are iterated from
    // this Arc while the session is borrowed mutably for I/O.
    let ctx = Arc::clone(&session.ctx);

    for packet in &ctx.cache.config_replay {
        if packet.id == REPLAY_MARKER_KNOWN_PACKS {
            let select = mc_protocol::configuration::SelectKnownPacks {
                packs: vec![mc_protocol::configuration::KnownPack::new(
                    "minecraft",
                    "core",
                    &settings.version_id,
                )],
            };
            if session
                .send(cid::SELECT_KNOWN_PACKS, &select.encode())
                .await
                .is_err()
            {
                return;
            }
            tracing::info!(peer = %session.peer, "select known packs sent");
            if !configuration_wait_known_packs(session).await {
                return;
            }
        } else if packet.id == cid::PLUGIN_MESSAGE {
            send_replay_with_brand_substitution(session, packet).await;
        } else if session.send(packet.id, replay_body(packet)).await.is_err() {
            return;
        }
    }

    if session.send(cid::FINISH_CONFIGURATION, &[]).await.is_err() {
        return;
    }
    tracing::info!(peer = %session.peer, "finish configuration sent");

    if !configuration_wait_ack(session).await {
        return;
    }
    tracing::info!(
        peer = %session.peer,
        "configuration acknowledged; entering play"
    );
    play_flow(session).await;
}

/// A replay payload's body (the id varint is a single byte for every id
/// in the replay bundles; larger ids are split on load).
fn replay_body(packet: &ReplayPacket) -> &[u8] {
    let id_len = varint_len(packet.payload[0]);
    &packet.payload[id_len..]
}

fn varint_len(first_byte: u8) -> usize {
    if first_byte & 0x80 == 0 {
        1
    } else {
        2 // replay ids are < 0x100 with the high bit set at most once
    }
}

/// Sends a replayed plugin message, substituting the brand with our own.
async fn send_replay_with_brand_substitution(session: &mut Session, packet: &ReplayPacket) {
    let body = replay_body(packet);
    if let Ok(message) = mc_protocol::configuration::PluginMessage::decode(PacketCursor::new(body))
    {
        if message.channel == "minecraft:brand" {
            let branded = mc_protocol::configuration::PluginMessage::brand("Horizon");
            let _ = session.send(cid::PLUGIN_MESSAGE, &branded.encode()).await;
            return;
        }
    }
    let _ = session.send(cid::PLUGIN_MESSAGE, body).await;
}

/// Waits for the client's Known Packs answer (and tolerates other
/// configuration packets). Returns false when the connection ended.
async fn configuration_wait_known_packs(session: &mut Session) -> bool {
    let settings = session.ctx.settings.clone();
    loop {
        match timeout(settings.packet_timeout, session.read_frame()).await {
            Ok(Ok(frame)) => match frame.id {
                cid::KNOWN_PACKS => {
                    match mc_protocol::configuration::KnownPacks::decode(PacketCursor::new(
                        &frame.body,
                    )) {
                        Ok(p) => tracing::info!(
                            peer = %session.peer,
                            packs = p.packs.len(),
                            "client known packs"
                        ),
                        Err(e) => tracing::warn!(
                            peer = %session.peer,
                            error = %e,
                            "malformed known packs"
                        ),
                    }
                    return true;
                }
                cid::CLIENT_INFORMATION => handle_client_information(session, &frame.body),
                cid::PLUGIN_MESSAGE => log_plugin_message(session, &frame.body, "configuration"),
                cid::KEEP_ALIVE_REPLY | cid::PONG | 0x06 | 0x08 | 0x09 => {}
                other => {
                    tracing::warn!(
                        peer = %session.peer,
                        state = "configuration",
                        id = other,
                        hex = %Session::hex_preview(&frame.body),
                        "unhandled packet"
                    );
                }
            },
            Ok(Err(e)) => {
                tracing::debug!(peer = %session.peer, error = %e, "configuration read failed");
                return false;
            }
            Err(_) => {
                session
                    .kick(cid::DISCONNECT, "Known packs negotiation timed out")
                    .await;
                return false;
            }
        }
    }
}

/// Waits for the Acknowledge Finish Configuration.
async fn configuration_wait_ack(session: &mut Session) -> bool {
    let settings = session.ctx.settings.clone();
    loop {
        match timeout(settings.packet_timeout, session.read_frame()).await {
            Ok(Ok(frame)) => match frame.id {
                cid::ACKNOWLEDGE_FINISH => return true,
                cid::PLUGIN_MESSAGE => {
                    log_plugin_message(session, &frame.body, "configuration");
                }
                cid::CLIENT_INFORMATION => handle_client_information(session, &frame.body),
                cid::KEEP_ALIVE_REPLY | cid::PONG => {}
                other => {
                    tracing::warn!(
                        peer = %session.peer,
                        state = "configuration",
                        id = other,
                        hex = %Session::hex_preview(&frame.body),
                        "unhandled packet"
                    );
                }
            },
            Ok(Err(e)) => {
                tracing::debug!(
                    peer = %session.peer,
                    error = %e,
                    "configuration ack read failed"
                );
                return false;
            }
            Err(_) => {
                session
                    .kick(cid::DISCONNECT, "Configuration acknowledgement timed out")
                    .await;
                return false;
            }
        }
    }
}

fn handle_client_information(session: &mut Session, body: &[u8]) {
    match mc_protocol::configuration::ClientInformation::decode(PacketCursor::new(body)) {
        Ok(info) => {
            session.client_view_distance = Some(info.view_distance);
            tracing::info!(
                peer = %session.peer,
                locale = %info.locale,
                view_distance = info.view_distance,
                "client information"
            );
        }
        Err(e) => {
            tracing::warn!(
                peer = %session.peer,
                error = %e,
                "malformed client information"
            );
        }
    }
}

fn log_plugin_message(session: &Session, body: &[u8], state: &str) {
    match mc_protocol::configuration::PluginMessage::decode(PacketCursor::new(body)) {
        Ok(message) => {
            let brand = mc_protocol::configuration::decode_brand(&message.data);
            tracing::info!(
                peer = %session.peer,
                state,
                channel = %message.channel,
                brand = brand.unwrap_or_default(),
                "plugin message"
            );
        }
        Err(e) => {
            tracing::warn!(
                peer = %session.peer,
                state,
                error = %e,
                "malformed plugin message"
            );
        }
    }
}

/// Sends the pre-position join burst (play Login, difficulty, abilities,
/// held item), then the spawn position sync, and waits for the 26.3
/// confirmation echo. Returns the spawn position on success.
async fn join_and_confirm(session: &mut Session) -> Option<(f64, f64, f64)> {
    let settings = session.ctx.settings.clone();
    let (sx, sy, sz) = session.ctx.world.player_spawn();

    let packets: Vec<_> = session.ctx.cache.play_pre_position.clone();
    for packet in &packets {
        match packet.id {
            pid::LOGIN => send_play_login(session).await,
            pid::PLAYER_ABILITIES => {
                let abilities = mc_protocol::play::PlayerAbilities {
                    flags: settings.abilities_flags(),
                    flying_speed: 0.05,
                    field_of_view_modifier: 0.1,
                };
                if session
                    .send(pid::PLAYER_ABILITIES, &abilities.encode())
                    .await
                    .is_err()
                {
                    return None;
                }
            }
            _ => {
                if session.send(packet.id, replay_body(packet)).await.is_err() {
                    return None;
                }
            }
        }
    }

    let sync = mc_protocol::play::PlayerPositionSync {
        teleport_id: 1,
        x: sx,
        y: sy,
        z: sz,
        velocity_x: 0.0,
        velocity_y: 0.0,
        velocity_z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0,
    };
    if session
        .send(pid::PLAYER_POSITION, &sync.encode())
        .await
        .is_err()
    {
        return None;
    }
    tracing::info!(
        peer = %session.peer,
        teleport_id = 1,
        x = sx,
        y = sy,
        z = sz,
        "spawn position sent; waiting for confirmation"
    );

    loop {
        match timeout(settings.packet_timeout, session.read_frame()).await {
            Ok(Ok(frame)) => match frame.id {
                pid::CONFIRM_TELEPORTATION => {
                    match ConfirmTeleportation::decode(PacketCursor::new(&frame.body)) {
                        Ok(confirm) if confirm.teleport_id == 1 => {
                            tracing::info!(peer = %session.peer, "teleport confirmed");
                            return Some((sx, sy, sz));
                        }
                        Ok(confirm) => {
                            tracing::warn!(
                                peer = %session.peer,
                                expected = 1,
                                got = confirm.teleport_id,
                                "teleport id mismatch"
                            );
                            session
                                .kick(pid::DISCONNECT, "Invalid teleport confirmation")
                                .await;
                            return None;
                        }
                        Err(e) => {
                            tracing::warn!(peer = %session.peer, error = %e, "malformed teleport confirm");
                            session
                                .kick(pid::DISCONNECT, "Malformed teleport confirmation")
                                .await;
                            return None;
                        }
                    }
                }
                pid::CLIENT_TICK_END => note_tick_end(session),
                pid::KEEP_ALIVE_REPLY => {}
                _ => {}
            },
            Ok(Err(e)) => {
                tracing::debug!(peer = %session.peer, error = %e, "teleport confirm read failed");
                return None;
            }
            Err(_) => {
                session
                    .kick(pid::DISCONNECT, "Teleport confirmation timed out")
                    .await;
                return None;
            }
        }
    }
}

/// Play state: join burst replay, spawn teleport + confirmation, then the
/// steady loop (keep-alives) until disconnect.
async fn play_flow(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    let Some((sx, sy, sz)) = join_and_confirm(session).await else {
        return;
    };
    let center = ((sx as i32) >> 4, (sz as i32) >> 4);
    if session
        .send(
            pid::GAME_EVENT,
            &crate::world_host::game_event_packet(13, 0.0),
        )
        .await
        .is_err()
    {
        return;
    }
    if session
        .send(
            pid::SET_CENTER_CHUNK,
            &crate::world_host::center_chunk_packet(center.0, center.1),
        )
        .await
        .is_err()
    {
        return;
    }
    let r = settings.view_distance;
    let mut batch: Vec<(i32, i32)> = Vec::new();
    for dx in -r..=r {
        for dz in -r..=r {
            batch.push((center.0 + dx, center.1 + dz));
        }
    }
    // Send the initial chunk burst with batch framing. The ack
    // (`Chunk Batch Received`) is a flow-control hint only; we do not
    // block the tick/keep-alive loop waiting for it — acks and client
    // packets are drained in the steady state below.
    if send_chunk_batch(session, &batch, 8).await.is_err() {
        return;
    }
    // `Set Default Spawn Position` carries a `LevelData.RespawnData`:
    // [dimension: string][packed BlockPos: i64][yaw: f32][pitch: f32].
    // Capture-verified (play 0x63, 37-byte body for the overworld spawn).
    let mut spawn_w = PacketWriter::new();
    spawn_w.string("minecraft:overworld");
    let packed =
        ((sx as i64 & 0x3FF_FFFF) << 38) | ((sz as i64 & 0x3FF_FFFF) << 12) | ((sy as i64) & 0xFFF);
    spawn_w.i64(packed);
    spawn_w.f32(0.0); // yaw
    spawn_w.f32(0.0); // pitch
    if session
        .send(pid::SET_DEFAULT_SPAWN, &spawn_w.finish())
        .await
        .is_err()
    {
        return;
    }
    steady_state(session).await;
}

/// Sends chunk packets wrapped in `Chunk Batch Start`/`Finished` framing.
///
/// `Chunk Batch Finished` carries a VarInt batch size: the number of chunk
/// packets sent since the matching `Chunk Batch Start`. Sending an empty
/// body makes the client fail to decode the packet and disconnect with
/// `failed to decode packet 'clientbound/minecraft:chunk_batch_finished'`.
///
/// `per_batch` chunks are sent per batch (vanilla paces streaming in small
/// batches); `usize::MAX` sends everything in a single batch.
async fn send_chunk_batch(
    session: &mut Session,
    chunks: &[(i32, i32)],
    per_batch: usize,
) -> std::io::Result<()> {
    let per_batch = per_batch.max(1);
    let mut start = 0usize;
    while start < chunks.len() {
        let end = (start + per_batch).min(chunks.len());
        session.send(pid::CHUNK_BATCH_START, &[]).await?;
        for &(cx, cz) in &chunks[start..end] {
            send_world_chunk(session, cx, cz).await;
        }
        let mut finished = PacketWriter::new();
        finished.varint((end - start) as i32);
        session
            .send(pid::CHUNK_BATCH_FINISHED, &finished.finish())
            .await?;
        start = end;
    }
    Ok(())
}

async fn send_world_chunk(session: &mut Session, cx: i32, cz: i32) {
    let Ok(chunk) = session.ctx.world.chunk(cx, cz) else {
        return;
    };
    let total_states = session.ctx.registry.state_count();
    let water = session
        .ctx
        .registry
        .state_for("minecraft:water", &[])
        .unwrap_or(-1);
    let lava = session
        .ctx
        .registry
        .state_for("minecraft:lava", &[])
        .unwrap_or(-1);
    let packet = mc_world::tracking::assemble_chunk_packet(&chunk, total_states, &[water, lava]);
    let _ = session
        .send(pid::LEVEL_CHUNK_WITH_LIGHT, &packet.body)
        .await;
}

async fn send_play_login(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    let packet = session
        .ctx
        .cache
        .play_pre_position
        .iter()
        .find(|p| p.id == pid::LOGIN)
        .cloned();
    let Some(packet) = packet else {
        tracing::error!(peer = %session.peer, "cache has no play login packet");
        return;
    };
    let body = replay_body(&packet);
    let Ok(mut login) = PlayLogin::decode(PacketCursor::new(body)) else {
        tracing::warn!(peer = %session.peer, "cached play login undecodable; sending raw");
        let _ = session.send(pid::LOGIN, body).await;
        return;
    };
    login.view_distance = settings.view_distance;
    login.game_mode = settings.gamemode;
    let encoded = login.encode();
    let _ = session.send(pid::LOGIN, &encoded).await;
}

async fn steady_state(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    let mut ticker = tokio::time::interval(Duration::from_millis(50));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.reset();
    ticker.tick().await;
    let mut last_sent = Instant::now();
    let mut pending: Option<i64> = None;
    let mut updates = session.ctx.updates.subscribe();
    let mut rng = mc_core::random::JavaRandom::new(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as i64 ^ d.as_secs() as i64)
            .unwrap_or(0),
    );
    let (px0, py0, pz0) = session.ctx.world.player_spawn();
    let mut px = px0;
    let mut py = py0;
    let mut pz = pz0;
    let mut player_chunks = mc_world::tracking::PlayerChunks::new(settings.view_distance);
    let center = ((px as i32) >> 4, (pz as i32) >> 4);
    for dx in -(settings.view_distance + 1)..=(settings.view_distance + 1) {
        for dz in -(settings.view_distance + 1)..=(settings.view_distance + 1) {
            player_chunks.sent.insert((center.0 + dx, center.1 + dz));
        }
    }
    tracing::info!(peer = %session.peer, "play steady state reached");
    loop {
        tokio::select! {
            frame = session.read_frame() => {
                match frame {
                    Ok(frame) => {
                        match frame.id {
                            pid::KEEP_ALIVE_REPLY => {
                                match mc_protocol::configuration::keepalive::decode_keep_alive(&frame.body) {
                                    Some(id) => match pending {
                                        Some(expected) if id == expected => { pending = None; }
                                        Some(expected) => {
                                            tracing::debug!(peer = %session.peer, expected, got = id, "dropping stale keep alive reply");
                                        }
                                        None => {}
                                    },
                                    None => {
                                        tracing::warn!(peer = %session.peer, "malformed keep alive reply");
                                    }
                                }
                            }
                            0x1E..=0x21 => {
                                if let Some((nx, ny, nz)) = decode_position(&frame.body, frame.id, px, py, pz) {
                                    px = nx;
                                    py = ny;
                                    pz = nz;
                                    let (to_send, to_forget) = player_chunks.update_center(px as i32, pz as i32);
                                    for (fx, fz) in &to_forget {
                                        // `Forget Level Chunk` carries a ChunkPos,
                                        // which the codec writes as one packed
                                        // long (`(x & 0xFFFFFFFF) | (z as u32) << 32`),
                                        // not two VarInts.
                                        let mut w = PacketWriter::new();
                                        let packed = (*fx as u32 as i64)
                                            | ((*fz as u32 as i64) << 32);
                                        w.i64(packed);
                                        let _ = session.send(pid::FORGET_CHUNK, &w.finish()).await;
                                    }
                                    if !to_send.is_empty() {
                                        if send_chunk_batch(session, &to_send, usize::MAX).await.is_err() {
                                            return;
                                        }
                                        tracing::debug!(peer = %session.peer, sent = to_send.len(), forgotten = to_forget.len(), "chunk streaming update");
                                    }
                                }
                            }
                            0x29 => {
                                handle_player_action(session, &frame.body, px, py, pz).await;
                            }
                            0x42 => {
                                handle_use_item_on(session, &frame.body, px, py, pz).await;
                            }
                            0x39 => {
                                track_creative_slot(session, &frame.body);
                            }
                            0x36 => {
                                tracing::debug!(peer = %session.peer, "held item changed");
                            }
                            pid::CLIENT_TICK_END => note_tick_end(session),
                            pid::CHUNK_BATCH_RECEIVED => {}
                            pid::PLAYER_LOADED => {
                                tracing::info!(peer = %session.peer, "player loaded");
                            }
                            pid::PONG => {}
                            0x26 => {
                                let _ = session.send(0x3F, &frame.body).await;
                            }
                            0x0E => {
                                handle_client_information(session, &frame.body);
                            }
                            0x16 => {
                                log_plugin_message(session, &frame.body, "play");
                            }
                            0x28 => {
                                tracing::debug!(peer = %session.peer, flags = frame.body.first().copied().unwrap_or(0), "client abilities update");
                            }
                            0x0C => {
                                tracing::info!(peer = %session.peer, hex = %Session::hex_preview(&frame.body), "client status");
                            }
                            other => {
                                tracing::warn!(peer = %session.peer, state = "play", id = other, len = frame.body.len(), hex = %Session::hex_preview(&frame.body), "unhandled packet");
                            }
                        }
                    }
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::UnexpectedEof {
                            tracing::info!(peer = %session.peer, "client disconnected");
                        } else {
                            tracing::warn!(peer = %session.peer, error = %e, "play read failed; disconnecting");
                            let _ = session.send(pid::DISCONNECT, &mc_protocol::configuration::disconnect::encode_reason("Internal read error")).await;
                        }
                        return;
                    }
                }
            }
            change = updates.recv() => {
                if let Ok(change) = change {
                    let packet = crate::world_host::block_update_packet(change.x, change.y, change.z, change.state);
                    if session.send(pid::BLOCK_UPDATE, &packet).await.is_err() {
                        return;
                    }
                }
            }
            _ = ticker.tick() => {
                match pending {
                    Some(_) => {
                        if last_sent.elapsed() >= settings.keep_alive_timeout {
                            tracing::warn!(peer = %session.peer, "keep alive timed out");
                            session.kick(pid::DISCONNECT, "Failed to keep alive: timed out").await;
                            return;
                        }
                    }
                    None => {
                        if last_sent.elapsed() >= settings.keep_alive_interval {
                            let id = rng.next_i64();
                            pending = Some(id);
                            last_sent = Instant::now();
                            if session.send(pid::KEEP_ALIVE, &mc_protocol::configuration::keepalive::encode_keep_alive(id)).await.is_err() {
                                tracing::debug!(peer = %session.peer, "keep alive write failed");
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn decode_position(body: &[u8], id: i32, ox: f64, oy: f64, oz: f64) -> Option<(f64, f64, f64)> {
    let mut c = PacketCursor::new(body);
    match id {
        0x1E | 0x1F => {
            let x = c.f64().ok()?;
            let y = c.f64().ok()?;
            let z = c.f64().ok()?;
            let _ = (c.f32().ok()?, c.f32().ok()?);
            let _flags = c.u8().ok()?;
            Some((x, y, z))
        }
        _ => Some((ox, oy, oz)),
    }
}

async fn handle_player_action(session: &mut Session, body: &[u8], px: f64, py: f64, pz: f64) {
    let Some(action) = crate::world_host::decode_player_action(body) else {
        tracing::warn!(peer = %session.peer, "malformed player action");
        return;
    };
    if action.status != 0 {
        let ack = crate::world_host::block_change_ack(action.sequence);
        let _ = session.send(0x04, &ack).await;
        return;
    }
    let dx = action.x as f64 + 0.5 - px;
    let dy = action.y as f64 + 0.5 - (py + 1.62);
    let dz = action.z as f64 + 0.5 - pz;
    let distance = (dx * dx + dy * dy + dz * dz).sqrt();
    if distance > 6.0 {
        tracing::warn!(peer = %session.peer, distance = distance, "dig beyond reach ignored");
        let ack = crate::world_host::block_change_ack(action.sequence);
        let _ = session.send(0x04, &ack).await;
        return;
    }
    let air = session.ctx.world.blocks.air;
    match session
        .ctx
        .world
        .set_block(action.x, action.y, action.z, air)
    {
        Ok(true) => {
            tracing::info!(peer = %session.peer, x = action.x, y = action.y, z = action.z, "block broken");
            let _ = session.ctx.updates.send(BlockChange {
                x: action.x,
                y: action.y,
                z: action.z,
                state: air,
            });
        }
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(peer = %session.peer, error = %e, "set_block failed");
        }
    }
    let ack = crate::world_host::block_change_ack(action.sequence);
    let _ = session.send(0x04, &ack).await;
}

async fn handle_use_item_on(session: &mut Session, body: &[u8], px: f64, py: f64, pz: f64) {
    let Some(use_on) = crate::world_host::decode_use_item_on(body) else {
        tracing::warn!(peer = %session.peer, "malformed use item on");
        return;
    };
    let held = session.held_item_name();
    let Some(state) = session.ctx.interaction.place_state(&held) else {
        let ack = crate::world_host::block_change_ack(use_on.sequence);
        let _ = session.send(0x04, &ack).await;
        return;
    };
    let dx = use_on.x as f64 + 0.5 - px;
    let dy = use_on.y as f64 + 0.5 - (py + 1.62);
    let dz = use_on.z as f64 + 0.5 - pz;
    let distance = (dx * dx + dy * dy + dz * dz).sqrt();
    if distance > 6.0 {
        tracing::warn!(peer = %session.peer, distance = distance, "place beyond reach ignored");
        let ack = crate::world_host::block_change_ack(use_on.sequence);
        let _ = session.send(0x04, &ack).await;
        return;
    }
    match session
        .ctx
        .world
        .set_block(use_on.x, use_on.y, use_on.z, state)
    {
        Ok(true) => {
            tracing::info!(peer = %session.peer, x = use_on.x, y = use_on.y, z = use_on.z, state, "block placed");
            let _ = session.ctx.updates.send(BlockChange {
                x: use_on.x,
                y: use_on.y,
                z: use_on.z,
                state,
            });
        }
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(peer = %session.peer, error = %e, "set_block failed");
        }
    }
    let ack = crate::world_host::block_change_ack(use_on.sequence);
    let _ = session.send(0x04, &ack).await;
}

fn track_creative_slot(session: &mut Session, body: &[u8]) {
    let mut c = PacketCursor::new(body);
    let _slot = match c.varint() {
        Ok(s) => s,
        Err(_) => return,
    };
    let count = match c.varint() {
        Ok(v) => v,
        Err(_) => return,
    };
    if count == 0 {
        return;
    }
    let item_id = match c.varint() {
        Ok(v) => v,
        Err(_) => return,
    };
    let name = session
        .ctx
        .registry
        .item_name(item_id)
        .unwrap_or_default()
        .to_string();
    tracing::debug!(peer = %session.peer, item = %name, "creative slot set");
    session.set_held_item(name);
}
