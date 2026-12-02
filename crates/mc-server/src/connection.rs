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
use mc_protocol::cursor::PacketCursor;
use mc_protocol::framing::PacketFrame;
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use mc_protocol::play::{ConfirmTeleportation, PlayLogin, PlayerPositionSync};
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
        ctx,
        reader: AsyncFrameReader::new(read_half),
        write_half,
        player_name: String::new(),
        player_uuid: Uuid::NIL,
        client_view_distance: None,
        logged_tick_end: false,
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
}

impl Session {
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

/// Play state: join burst replay, spawn teleport + confirmation, then the
/// steady loop (keep-alives) until disconnect.
async fn play_flow(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    let ctx = Arc::clone(&session.ctx);

    // Pre-position replay with Login and abilities substitution.
    for packet in &ctx.cache.play_pre_position {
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
                    return;
                }
            }
            _ => {
                if session.send(packet.id, replay_body(packet)).await.is_err() {
                    return;
                }
            }
        }
    }

    // Spawn teleport (values captured from the vanilla exchange).
    let teleport = session.ctx.cache.teleport;
    let sync = PlayerPositionSync {
        teleport_id: teleport.id,
        x: teleport.x,
        y: teleport.y,
        z: teleport.z,
        velocity_x: 0.0,
        velocity_y: 0.0,
        velocity_z: 0.0,
        yaw: teleport.yaw,
        pitch: teleport.pitch,
        flags: 0,
    };
    if session
        .send(pid::PLAYER_POSITION, &sync.encode())
        .await
        .is_err()
    {
        return;
    }
    tracing::info!(
        peer = %session.peer,
        teleport_id = teleport.id,
        x = teleport.x,
        y = teleport.y,
        z = teleport.z,
        "spawn position sent; waiting for confirmation"
    );

    // Wait for the 26.3 confirmation echo (other packets tolerated).
    loop {
        match timeout(settings.packet_timeout, session.read_frame()).await {
            Ok(Ok(frame)) => {
                tracing::debug!(peer = %session.peer, state = "play", id = frame.id, "frame while waiting for teleport confirm");
                match frame.id {
                    pid::CONFIRM_TELEPORTATION => {
                        match ConfirmTeleportation::decode(PacketCursor::new(&frame.body)) {
                            Ok(confirm) if confirm.teleport_id == teleport.id => {
                                tracing::info!(
                                    peer = %session.peer,
                                    teleport_id = confirm.teleport_id,
                                    "teleport confirmed"
                                );
                                break;
                            }
                            Ok(confirm) => {
                                tracing::warn!(
                                    peer = %session.peer,
                                    expected = teleport.id,
                                    got = confirm.teleport_id,
                                    "teleport id mismatch"
                                );
                                session
                                    .kick(pid::DISCONNECT, "Invalid teleport confirmation")
                                    .await;
                                return;
                            }
                            Err(e) => {
                                tracing::warn!(
                                    peer = %session.peer,
                                    error = %e,
                                    "malformed teleport confirm"
                                );
                                session
                                    .kick(pid::DISCONNECT, "Malformed teleport confirmation")
                                    .await;
                                return;
                            }
                        }
                    }
                    pid::CLIENT_TICK_END => note_tick_end(session),
                    pid::KEEP_ALIVE_REPLY => {}
                    other => {
                        tracing::debug!(
                            peer = %session.peer,
                            state = "play",
                            id = other,
                            "packet during teleport wait"
                        );
                    }
                }
            }
            Ok(Err(e)) => {
                tracing::debug!(
                    peer = %session.peer,
                    error = %e,
                    "teleport confirm read failed"
                );
                return;
            }
            Err(_) => {
                session
                    .kick(pid::DISCONNECT, "Teleport confirmation timed out")
                    .await;
                return;
            }
        }
    }

    // Post-position replay: default spawn, game event 13 (waiting for
    // chunks), center chunk, chunk batches, attributes, etc.
    for packet in &ctx.cache.play_post_position {
        if session.send(packet.id, replay_body(packet)).await.is_err() {
            return;
        }
    }

    steady_state(session).await;
}

/// Sends the play Login packet, substituting configured view distance and
/// gamemode into the replayed vanilla values.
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
    let mut login = match PlayLogin::decode(PacketCursor::new(body)) {
        Ok(login) => login,
        Err(e) => {
            tracing::warn!(peer = %session.peer, error = %e, "cached play login undecodable; sending raw");
            let _ = session.send(pid::LOGIN, body).await;
            return;
        }
    };
    login.view_distance = settings.view_distance;
    login.game_mode = settings.gamemode;
    let encoded = login.encode();
    if let Err(e) = session.send(pid::LOGIN, &encoded).await {
        tracing::debug!(peer = %session.peer, error = %e, "play login write failed");
    }
}

fn note_tick_end(session: &mut Session) {
    if !session.logged_tick_end {
        session.logged_tick_end = true;
        tracing::debug!(
            peer = %session.peer,
            "client tick end received (client is ticking)"
        );
    }
}

/// The steady play loop: serve keep-alives (one outstanding at a time,
/// disconnect on the reply timeout like vanilla), tolerate/track
/// everything the client sends, and never panic on junk.
async fn steady_state(session: &mut Session) {
    let settings = session.ctx.settings.clone();
    // Fine-grained ticker for deadline checks; keep-alives are sent when
    // none is outstanding and the interval has elapsed, and the client is
    // disconnected when a sent keep-alive goes unanswered for the timeout.
    let mut ticker = tokio::time::interval(Duration::from_millis(50));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.reset();
    ticker.tick().await; // consume the immediate first tick
    let mut last_sent = Instant::now();
    let mut pending: Option<i64> = None;
    let mut rng = mc_core::random::JavaRandom::new(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as i64 ^ d.as_secs() as i64)
            .unwrap_or(0),
    );

    tracing::info!(peer = %session.peer, "play steady state reached");

    loop {
        tokio::select! {
            frame = session.read_frame() => {
                match frame {
                    Ok(frame) => {
                        match frame.id {
                            pid::KEEP_ALIVE_REPLY => {
                                match mc_protocol::configuration::keepalive::decode_keep_alive(
                                    &frame.body,
                                ) {
                                    Some(id) => {
                                        match pending {
                                            Some(expected) if id == expected => {
                                                pending = None;
                                            }
                                            // Stale or unsolicited replies are
                                            // dropped: vanilla only disconnects
                                            // on the keep-alive timeout.
                                            Some(expected) => {
                                                tracing::debug!(
                                                    peer = %session.peer,
                                                    expected,
                                                    got = id,
                                                    "dropping stale keep alive reply"
                                                );
                                            }
                                            None => {}
                                        }
                                    }
                                    None => {
                                        tracing::warn!(
                                            peer = %session.peer,
                                            "malformed keep alive reply"
                                        );
                                    }
                                }
                            }
                            pid::CONFIRM_TELEPORTATION => {
                                tracing::debug!(peer = %session.peer, "unexpected teleport confirm");
                            }
                            pid::CLIENT_TICK_END => note_tick_end(session),
                            pid::CHUNK_BATCH_RECEIVED => {}
                            pid::PLAYER_LOADED => {
                                tracing::info!(peer = %session.peer, "player loaded");
                            }
                            0x1E..=0x21 => {
                                // Movement packets: not simulated in the void
                                // world yet; tracked at trace level.
                                tracing::trace!(
                                    peer = %session.peer,
                                    state = "play",
                                    id = frame.id,
                                    "movement"
                                );
                            }
                            pid::PONG => {}
                            pid::PING_REQUEST => {
                                // Layout unverified by capture; echo the raw
                                // payload byte-for-byte.
                                let _ = session.send(0x3F, &frame.body).await;
                            }
                            0x0E => {
                                // Play-state Client Information.
                                handle_client_information(session, &frame.body);
                            }
                            0x16 => {
                                log_plugin_message(session, &frame.body, "play");
                            }
                            0x28 => {
                                tracing::debug!(
                                    peer = %session.peer,
                                    flags = frame.body.first().copied().unwrap_or(0),
                                    "client abilities update"
                                );
                            }
                            0x0C => {
                                tracing::info!(
                                    peer = %session.peer,
                                    hex = %Session::hex_preview(&frame.body),
                                    "client status"
                                );
                            }
                            other => {
                                tracing::warn!(
                                    peer = %session.peer,
                                    state = "play",
                                    id = other,
                                    len = frame.body.len(),
                                    hex = %Session::hex_preview(&frame.body),
                                    "unhandled packet"
                                );
                            }
                        }
                    }
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::UnexpectedEof {
                            tracing::info!(peer = %session.peer, "client disconnected");
                        } else {
                            tracing::warn!(
                                peer = %session.peer,
                                error = %e,
                                "play read failed; disconnecting"
                            );
                            let _ = session
                                .send(pid::DISCONNECT, &mc_protocol::configuration::disconnect::encode_reason("Internal read error"))
                                .await;
                        }
                        return;
                    }
                }
            }
            _ = ticker.tick() => {
                match pending {
                    Some(_) => {
                        // A keep-alive is outstanding: kick when the reply
                        // timeout elapses.
                        if last_sent.elapsed() >= settings.keep_alive_timeout {
                            tracing::warn!(peer = %session.peer, "keep alive timed out");
                            session
                                .kick(pid::DISCONNECT, "Failed to keep alive: timed out")
                                .await;
                            return;
                        }
                    }
                    None => {
                        if last_sent.elapsed() >= settings.keep_alive_interval {
                            let id = rng.next_i64();
                            pending = Some(id);
                            last_sent = Instant::now();
                            if session
                                .send(
                                    pid::KEEP_ALIVE,
                                    &mc_protocol::configuration::keepalive::encode_keep_alive(id),
                                )
                                .await
                                .is_err()
                            {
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
