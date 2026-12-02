//! Builds the server's runtime data cache from a capture file.
//!
//! The cache is derived entirely from the user's own vanilla install
//! (via the captured exchange) and lives in a git-ignored directory.
//! Format (v1), all files JSON:
//!
//! * `meta.json` — protocol, compression threshold, spawn teleport
//!   values, center chunk.
//! * `config_replay.json` — ordered static clientbound configuration
//!   packets as `{id, hex}` (hex = packet id VarInt + body).
//! * `play_pre_position.json` / `play_post_position.json` — ordered
//!   static clientbound play packets around the spawn position sync.
//!
//! Packets that are per-connection or dynamic (keep-alive, ping,
//! position sync itself, player info, time, disconnects, known-packs
//! negotiation) are excluded from the replay bundles; the server
//! generates its own.

use std::io::BufRead;
use std::path::Path;

use serde_json::{json, Value};

use crate::tap::{Direction, State};

/// Clientbound configuration packets that are identical for every
/// connecting client (registry data, tags, feature flags, brand, ...).
const CONFIG_STATIC: &[i32] = &[
    0x01, // plugin message (brand)
    0x06, // reset chat
    0x07, // registry data
    0x08, // resource pack pop
    0x09, // resource pack push
    0x0A, // post effects
    0x0B, // store cookie
    0x0D, // feature flags
    0x0E, // update tags
    0x10, // custom report details
    0x11, // server links
    0x14, // code of conduct
];

/// Clientbound play packets that are identical for every connecting
/// client in the join sequence.
const PLAY_STATIC: &[i32] = &[
    0x00, // bundle delimiter
    0x0A, // change difficulty
    0x0B, // chunk batch finished
    0x0C, // chunk batch start
    0x0E, // clear titles
    0x10, // commands
    0x12, // set container content
    0x22, // entity event
    0x27, // game event
    0x2C, // initialize world border
    0x2E, // level chunk with light
    0x31, // update light
    0x32, // login (play)
    0x41, // player abilities
    0x4B, // recipe book add
    0x4C, // recipe book remove
    0x4D, // recipe book settings
    0x53, // post effects
    0x60, // set center chunk
    0x63, // set default spawn position
    0x65, // set entity metadata
    0x69, // set experience
    0x6A, // set health
    0x6B, // set held item
    0x71, // set simulation distance
    0x61, // set render distance
    0x85, // update advancements
    0x86, // update attributes
    0x89, // update tags
];

struct PlayTeleport {
    teleport_id: i32,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
}

pub fn run(path: &Path, out_dir: &Path) {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("mc-capture: cannot open {}: {e}", path.display());
            std::process::exit(1);
        }
    };

    let mut compression_threshold: Option<u32> = None;
    let mut protocol: Option<i32> = None;
    let mut config_replay: Vec<Value> = Vec::new();
    let mut play_pre: Vec<Value> = Vec::new();
    let mut play_post: Vec<Value> = Vec::new();
    let mut teleport: Option<PlayTeleport> = None;
    let mut center_chunk: Option<(i32, i32)> = None;
    let mut saw_finish_config = false;

    let reader = std::io::BufReader::new(file);
    for line in reader.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v.get("format").is_some() {
            continue;
        }
        let Some(dir) = v["dir"].as_str().and_then(Direction::from_name) else {
            continue;
        };
        let Some(state) = v["state"].as_str().and_then(State::from_name) else {
            continue;
        };
        if dir == Direction::ClientToServer && state == State::Handshake && protocol.is_none() {
            let hex = v["hex"].as_str().unwrap_or("").to_string();
            let bytes = hex_bytes(&hex);
            let mut c = mc_protocol::cursor::PacketCursor::new(&bytes);
            let _id = c.varint(); // skip packet id
            protocol = c.varint().ok();
            continue;
        }
        if dir != Direction::ServerToClient {
            continue;
        }
        let id = v["id"].as_i64().unwrap_or(-1) as i32;
        let hex = v["hex"].as_str().unwrap_or("").to_string();

        match state {
            State::Login => {
                if id == 0x03 {
                    let bytes = hex_bytes(&hex);
                    let mut c = mc_protocol::cursor::PacketCursor::new(&bytes);
                    let _id = c.varint(); // skip packet id
                    if let Ok(threshold) = c.varint() {
                        compression_threshold = Some(u32::try_from(threshold).unwrap_or(u32::MAX));
                    }
                }
            }
            State::Configuration => {
                if id == 0x03 {
                    saw_finish_config = true;
                }
                if id == 0x0F {
                    // The server sends its own Select Known Packs at this
                    // point and waits for the client's answer; record the
                    // marker instead of the packet.
                    config_replay.push(json!({
                        "id": -1,
                        "hex": "SELECT_KNOWN_PACKS",
                    }));
                } else if CONFIG_STATIC.contains(&id) && !saw_finish_config {
                    config_replay.push(json!({ "id": id, "hex": hex }));
                }
            }
            State::Play => {
                if id == 0x49 && teleport.is_none() {
                    // Synchronize Player Position: the spawn teleport.
                    let bytes = hex_bytes(&hex);
                    let mut c = mc_protocol::cursor::PacketCursor::new(&bytes[1..]); // skip id
                    let teleport_id = c.varint().unwrap_or(0);
                    let x = c.f64().unwrap_or(0.0);
                    let y = c.f64().unwrap_or(0.0);
                    let z = c.f64().unwrap_or(0.0);
                    let _vx = c.f64().unwrap_or(0.0);
                    let _vy = c.f64().unwrap_or(0.0);
                    let _vz = c.f64().unwrap_or(0.0);
                    let yaw = c.f32().unwrap_or(0.0);
                    let pitch = c.f32().unwrap_or(0.0);
                    let _flags = c.i32().unwrap_or(0);
                    teleport = Some(PlayTeleport {
                        teleport_id,
                        x,
                        y,
                        z,
                        yaw,
                        pitch,
                    });
                    continue;
                }
                if id == 0x60 && center_chunk.is_none() {
                    let bytes = hex_bytes(&hex);
                    let mut c = mc_protocol::cursor::PacketCursor::new(&bytes[1..]);
                    center_chunk = Some((c.varint().unwrap_or(0), c.varint().unwrap_or(0)));
                }
                if PLAY_STATIC.contains(&id) {
                    if teleport.is_some() {
                        play_post.push(json!({ "id": id, "hex": hex }));
                    } else {
                        play_pre.push(json!({ "id": id, "hex": hex }));
                    }
                }
            }
            State::Handshake | State::Status => {}
        }
    }

    let Some(threshold) = compression_threshold else {
        eprintln!(
            "mc-capture: capture contains no Set Compression packet; refusing to extract (is this a login capture?)"
        );
        std::process::exit(1);
    };
    let Some(teleport) = teleport else {
        eprintln!(
            "mc-capture: capture contains no Synchronize Player Position; refusing to extract (did the session reach play?)"
        );
        std::process::exit(1);
    };

    if std::fs::create_dir_all(out_dir).is_err() {
        eprintln!("mc-capture: cannot create {}", out_dir.display());
        std::process::exit(1);
    }

    let meta = json!({
        "format": "horizon-vanilla-cache-v1",
        "captured_from": path.display().to_string(),
        "protocol": protocol.unwrap_or(0),
        "compression_threshold": threshold,
        "teleport": {
            "id": teleport.teleport_id,
            "x": teleport.x,
            "y": teleport.y,
            "z": teleport.z,
            "yaw": teleport.yaw,
            "pitch": teleport.pitch,
        },
        "center_chunk": {
            "x": center_chunk.map(|(x, _)| x).unwrap_or(0),
            "z": center_chunk.map(|(_, z)| z).unwrap_or(0),
        },
    });
    write_json(&out_dir.join("meta.json"), &meta);
    write_json(&out_dir.join("config_replay.json"), &json!(config_replay));
    write_json(&out_dir.join("play_pre_position.json"), &json!(play_pre));
    write_json(&out_dir.join("play_post_position.json"), &json!(play_post));

    eprintln!(
        "mc-capture: extracted {} config packets, {} play packets before position sync, {} after; threshold={threshold}; teleport=({}, {:.2}, {:.2}, {:.2})",
        config_replay.len(),
        play_pre.len(),
        play_post.len(),
        teleport.teleport_id,
        teleport.x,
        teleport.y,
        teleport.z,
    );
}

fn write_json(path: &Path, value: &Value) {
    let pretty = serde_json::to_string_pretty(value).expect("serializable");
    if let Err(e) = std::fs::write(path, pretty) {
        eprintln!("mc-capture: cannot write {}: {e}", path.display());
        std::process::exit(1);
    }
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .filter_map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok())
        .collect()
}
