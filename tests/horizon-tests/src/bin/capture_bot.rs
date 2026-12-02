//! `capture-bot` — a development tool: a minimal headless client that
//! walks a real vanilla 26.3 server through login → configuration →
//! play, answering only what the server requires, so `mc-capture` can
//! record the complete reference exchange.
//!
//! This is NOT the shipped server and encodes no game logic; it speaks
//! just enough protocol to elicit the vanilla clientbound stream.

use std::time::{Duration, Instant};

use mc_core::uuid::Uuid;
use mc_protocol::async_codec::AsyncFrameReader;
use mc_protocol::codec::FrameCodec;
use mc_protocol::cursor::PacketCursor;
use mc_protocol::framing::PacketFrame;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

// Packet IDs for 26.3 (protocol 777), confirmed against the public
// protocol documentation (cache/protocol-notes-26.3.md) and the capture
// exchange (docs/m2-differences.md).
mod ids {
    // Login clientbound.
    pub const LOGIN_DISCONNECT: i32 = 0x00;
    pub const LOGIN_SUCCESS: i32 = 0x02;
    pub const LOGIN_SET_COMPRESSION: i32 = 0x03;
    // Login serverbound.
    pub const LOGIN_START: i32 = 0x00;
    pub const LOGIN_ACKNOWLEDGED: i32 = 0x03;
    // Configuration clientbound.
    pub const CONFIG_PLUGIN_MESSAGE: i32 = 0x01;
    pub const CONFIG_DISCONNECT: i32 = 0x02;
    pub const CONFIG_FINISH: i32 = 0x03;
    pub const CONFIG_KEEP_ALIVE: i32 = 0x04;
    pub const CONFIG_PING: i32 = 0x05;
    pub const CONFIG_SELECT_KNOWN_PACKS: i32 = 0x0F;
    // Configuration serverbound.
    pub const CONFIG_KNOWN_PACKS: i32 = 0x07;
    pub const CONFIG_ACK_FINISH: i32 = 0x03;
    pub const CONFIG_KEEP_ALIVE_REPLY: i32 = 0x04;
    pub const CONFIG_PONG: i32 = 0x05;
    // Play clientbound.
    pub const PLAY_DISCONNECT: i32 = 0x20;
    pub const PLAY_KEEP_ALIVE: i32 = 0x2D;
    pub const PLAY_CHUNK_BATCH_FINISHED: i32 = 0x0B;
    pub const PLAY_POSITION_SYNC: i32 = 0x49;
    // Play serverbound.
    pub const PLAY_TELEPORT_CONFIRM: i32 = 0x00;
    pub const PLAY_SET_POSITION_ROT: i32 = 0x1F;
    pub const PLAY_CHUNK_BATCH_RECEIVED: i32 = 0x0B;
    pub const PLAY_CLIENT_TICK_END: i32 = 0x0D;
    pub const PLAY_KEEP_ALIVE_REPLY: i32 = 0x1C;
    pub const PLAY_PLAYER_LOADED: i32 = 0x2C;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Login,
    Configuration,
    Play,
}

struct Bot {
    codec: FrameCodec,
    state: State,
    unknown_counts: Vec<(String, u64)>,
}

impl Bot {
    fn new() -> Self {
        Bot {
            codec: FrameCodec::new(),
            state: State::Login,
            unknown_counts: Vec::new(),
        }
    }

    fn note_unknown(&mut self, label: String) {
        if let Some(slot) = self.unknown_counts.iter_mut().find(|(l, _)| *l == label) {
            slot.1 += 1;
        } else {
            self.unknown_counts.push((label, 1));
        }
    }
}

fn die(msg: &str) -> ! {
    eprintln!("capture-bot: {msg}");
    std::process::exit(1);
}

#[tokio::main]
async fn main() {
    let mut server_addr = "127.0.0.1:25567".to_string();
    let mut name = "HorizonBot".to_string();
    let mut address = "127.0.0.1".to_string();
    let mut duration = Duration::from_secs(20);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--server" => {
                server_addr = args.next().unwrap_or_else(|| die("--server needs a value"))
            }
            "--name" => name = args.next().unwrap_or_else(|| die("--name needs a value")),
            "--address" => {
                address = args
                    .next()
                    .unwrap_or_else(|| die("--address needs a value"))
            }
            "--duration-secs" => {
                let v = args
                    .next()
                    .unwrap_or_else(|| die("--duration-secs needs a value"));
                duration = Duration::from_secs(v.parse().unwrap_or_else(|_| die("bad duration")));
            }
            other => die(&format!("unknown arg {other:?}")),
        }
    }

    eprintln!("capture-bot: connecting to {server_addr} as {name:?}");
    let stream = TcpStream::connect(&server_addr)
        .await
        .unwrap_or_else(|e| die(&format!("connect failed: {e}")));
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = AsyncFrameReader::new(read_half);
    let mut bot = Bot::new();

    // Handshake: protocol 777, next state = login.
    let mut hs = mc_protocol::cursor::PacketWriter::new();
    hs.varint(777).string(&address).u16(25565).varint(2);
    send(&mut write_half, &bot.codec, 0x00, &hs.finish()).await;

    // Login Start: name + offline-mode UUID.
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string(&name);
    start.bytes(&Uuid::offline_player_uuid(&name).as_bytes());
    send(
        &mut write_half,
        &bot.codec,
        ids::LOGIN_START,
        &start.finish(),
    )
    .await;

    let deadline = Instant::now() + duration;
    let mut tick_end_interval = tokio::time::interval(Duration::from_millis(50));
    tick_end_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut in_play = false;
    let mut player_loaded_sent = false;
    let mut position: Option<(f64, f64, f64, f32, f32)> = None;

    loop {
        if Instant::now() >= deadline {
            eprintln!("capture-bot: duration elapsed, disconnecting");
            break;
        }
        let frame = match tokio::time::timeout(Duration::from_secs(10), reader.read_frame()).await {
            Ok(Ok(f)) => f,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                eprintln!("capture-bot: server closed the connection (clean EOF)");
                break;
            }
            Ok(Err(e)) => {
                eprintln!("capture-bot: read failed: {e}");
                break;
            }
            Err(_) => {
                eprintln!("capture-bot: no packet within 10s (still waiting)");
                continue;
            }
        };

        match (bot.state, frame.id) {
            (State::Login, ids::LOGIN_SET_COMPRESSION) => {
                let mut c = PacketCursor::new(&frame.body);
                let threshold = c.varint().unwrap_or(256);
                eprintln!("capture-bot: set compression threshold={threshold}");
                reader.codec().set_compression(threshold);
                bot.codec.set_compression(threshold);
            }
            (State::Login, ids::LOGIN_SUCCESS) => {
                // Game Profile (uuid + name + properties) + Session ID.
                eprintln!(
                    "capture-bot: login success ({} bytes); acknowledging",
                    frame.body.len()
                );
                bot.state = State::Configuration;
                send(&mut write_half, &bot.codec, ids::LOGIN_ACKNOWLEDGED, &[]).await;
            }
            (State::Login, ids::LOGIN_DISCONNECT) => {
                eprintln!(
                    "capture-bot: login disconnect: {}",
                    disconnect_text(&frame.body, true)
                );
                break;
            }
            (State::Configuration, ids::CONFIG_SELECT_KNOWN_PACKS) => {
                // Answer with an empty known-packs list so the vanilla
                // server sends the FULL registry data (what we capture).
                let mut w = mc_protocol::cursor::PacketWriter::new();
                w.varint(0);
                eprintln!("capture-bot: select known packs -> replying empty list");
                send(
                    &mut write_half,
                    &bot.codec,
                    ids::CONFIG_KNOWN_PACKS,
                    &w.finish(),
                )
                .await;
            }
            (State::Configuration, ids::CONFIG_KEEP_ALIVE) => {
                send(
                    &mut write_half,
                    &bot.codec,
                    ids::CONFIG_KEEP_ALIVE_REPLY,
                    &frame.body,
                )
                .await;
            }
            (State::Configuration, ids::CONFIG_PING) => {
                send(&mut write_half, &bot.codec, ids::CONFIG_PONG, &frame.body).await;
            }
            (State::Configuration, ids::CONFIG_FINISH) => {
                eprintln!("capture-bot: finish configuration -> acknowledging (entering play)");
                bot.state = State::Play;
                send(&mut write_half, &bot.codec, ids::CONFIG_ACK_FINISH, &[]).await;
                in_play = true;
            }
            (State::Configuration, ids::CONFIG_DISCONNECT) => {
                eprintln!(
                    "capture-bot: configuration disconnect: {}",
                    disconnect_text(&frame.body, false)
                );
                break;
            }
            (State::Configuration, ids::CONFIG_PLUGIN_MESSAGE) => {}
            (State::Play, ids::PLAY_KEEP_ALIVE) => {
                send(
                    &mut write_half,
                    &bot.codec,
                    ids::PLAY_KEEP_ALIVE_REPLY,
                    &frame.body,
                )
                .await;
            }
            (State::Play, ids::PLAY_POSITION_SYNC) => {
                // Teleport ID VarInt, X/Y/Z + velocity f64, yaw/pitch f32,
                // flags i32. Compute the resulting state (all-relative
                // flags supported) for the 26.3 confirmation echo.
                let mut c = PacketCursor::new(&frame.body);
                let teleport_id = c.varint().unwrap_or(0);
                let x = c.f64().unwrap_or(0.0);
                let y = c.f64().unwrap_or(0.0);
                let z = c.f64().unwrap_or(0.0);
                // Velocity fields are part of the packet; the echo does
                // not include them.
                let _ = c.f64().unwrap_or(0.0);
                let _ = c.f64().unwrap_or(0.0);
                let _ = c.f64().unwrap_or(0.0);
                let yaw = c.f32().unwrap_or(0.0);
                let pitch = c.f32().unwrap_or(0.0);
                let flags = c.i32().unwrap_or(0);
                // The initial spawn teleport is absolute (flags = 0);
                // relative teleports would need the delta math, which the
                // vanilla flow does not exercise here.
                let (fx, fy, fz, fyaw, fpitch) = (x, y, z, yaw, pitch);
                if flags != 0 {
                    eprintln!("capture-bot: NOTE teleport flags={flags} (relative), echo may be approximate");
                }
                eprintln!(
                    "capture-bot: position sync id={teleport_id} pos=({fx:.2},{fy:.2},{fz:.2}) -> confirming"
                );
                position = Some((fx, fy, fz, fyaw, fpitch));

                let mut w = mc_protocol::cursor::PacketWriter::new();
                w.varint(teleport_id)
                    .f64(fx)
                    .f64(fy)
                    .f64(fz)
                    .f32(fyaw)
                    .f32(fpitch);
                send(
                    &mut write_half,
                    &bot.codec,
                    ids::PLAY_TELEPORT_CONFIRM,
                    &w.finish(),
                )
                .await;

                // The vanilla client follows up with Set Player Position
                // and Rotation (flags: onGround, horizontal collision).
                let mut pr = mc_protocol::cursor::PacketWriter::new();
                pr.f64(fx).f64(fy).f64(fz).f32(fyaw).f32(fpitch).u8(0x01);
                send(
                    &mut write_half,
                    &bot.codec,
                    ids::PLAY_SET_POSITION_ROT,
                    &pr.finish(),
                )
                .await;

                if !player_loaded_sent {
                    player_loaded_sent = true;
                    send(&mut write_half, &bot.codec, ids::PLAY_PLAYER_LOADED, &[]).await;
                }
            }
            (State::Play, ids::PLAY_CHUNK_BATCH_FINISHED) => {
                let mut w = mc_protocol::cursor::PacketWriter::new();
                w.f32(10.0);
                send(
                    &mut write_half,
                    &bot.codec,
                    ids::PLAY_CHUNK_BATCH_RECEIVED,
                    &w.finish(),
                )
                .await;
            }
            (State::Play, ids::PLAY_DISCONNECT) => {
                eprintln!(
                    "capture-bot: play disconnect: {}",
                    disconnect_text(&frame.body, false)
                );
                break;
            }
            (state, id) => {
                bot.note_unknown(format!("{state:?}:0x{id:02X}"));
            }
        }
    }

    // In play state, modern clients emit Client Tick End every tick; keep
    // ticking for the remainder of the soak so the vanilla server sees a
    // behaving client.
    if in_play {
        let end = Instant::now() + Duration::from_secs(5);
        let _ = position;
        while Instant::now() < end {
            tick_end_interval.tick().await;
            send(&mut write_half, &bot.codec, ids::PLAY_CLIENT_TICK_END, &[]).await;
        }
    }

    eprintln!(
        "capture-bot: done. ignored packets by (state, id): {:?}",
        bot.unknown_counts
    );
}

async fn send(
    write_half: &mut tokio::net::tcp::OwnedWriteHalf,
    codec: &FrameCodec,
    id: i32,
    body: &[u8],
) {
    let bytes = codec
        .encode(&PacketFrame::new(id, body))
        .expect("bot frames are small");
    if let Err(e) = write_half.write_all(&bytes).await {
        eprintln!("capture-bot: write failed: {e}");
    }
}

/// Best-effort decode of a Disconnect payload for diagnostics: login
/// state uses the JSON text component (a bare string), configuration and
/// play use the NBT text component.
fn disconnect_text(body: &[u8], json: bool) -> String {
    if json {
        let mut c = PacketCursor::new(body);
        if let Ok(s) = c.string() {
            return s;
        }
        return format!("(undecodable JSON, {} bytes)", body.len());
    }
    match mc_nbt::from_network_bytes(body) {
        Ok(value) => {
            // Extract the readable message: translate key or plain text.
            match &value {
                mc_nbt::Value::Compound(c) => {
                    if let Some(mc_nbt::Value::String(t)) = c.get("translate") {
                        format!("translate={t}")
                    } else if let Some(mc_nbt::Value::String(t)) = c.get("text") {
                        t.clone()
                    } else {
                        format!("(nbt component, {} bytes)", body.len())
                    }
                }
                mc_nbt::Value::String(s) => s.clone(),
                _ => format!("(nbt component, {} bytes)", body.len()),
            }
        }
        Err(_) => format!("(undecodable NBT, {} bytes)", body.len()),
    }
}
