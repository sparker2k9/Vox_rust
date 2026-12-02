//! Prints a human-readable per-packet table from a capture file, for
//! diffing exchanges between runs.

use std::io::BufRead;
use std::path::Path;

use serde_json::Value;

use crate::tap::{Direction, State};

/// Well-known packet names per state. Names come from the protocol
/// documentation; IDs are validated against captures.
fn packet_name(state: &str, id: i32, dir: &str) -> &'static str {
    match (state, dir, id) {
        ("handshake", "c2s", 0x00) => "Intention (Handshake)",
        // Login.
        ("login", "c2s", 0x00) => "Login Start",
        ("login", "c2s", 0x02) => "Login Plugin Response",
        ("login", "c2s", 0x03) => "Login Acknowledged",
        ("login", "s2c", 0x00) => "Login Disconnect",
        ("login", "s2c", 0x01) => "Encryption Request",
        ("login", "s2c", 0x02) => "Login Success",
        ("login", "s2c", 0x03) => "Set Compression",
        ("login", "s2c", 0x04) => "Cookie Request",
        // Configuration clientbound.
        ("configuration", "s2c", 0x00) => "Cookie Request",
        ("configuration", "s2c", 0x01) => "Plugin Message",
        ("configuration", "s2c", 0x02) => "Disconnect",
        ("configuration", "s2c", 0x03) => "Finish Configuration",
        ("configuration", "s2c", 0x04) => "Keep Alive",
        ("configuration", "s2c", 0x05) => "Ping",
        ("configuration", "s2c", 0x06) => "Reset Chat",
        ("configuration", "s2c", 0x07) => "Registry Data",
        ("configuration", "s2c", 0x08) => "Resource Pack Pop",
        ("configuration", "s2c", 0x09) => "Resource Pack Push",
        ("configuration", "s2c", 0x0A) => "Store Cookie",
        ("configuration", "s2c", 0x0B) => "Transfer",
        ("configuration", "s2c", 0x0C) => "Feature Flags",
        ("configuration", "s2c", 0x0D) => "Custom Report Details",
        ("configuration", "s2c", 0x0E) => "Server Links",
        ("configuration", "s2c", 0x0F) => "Select Known Packs",
        // Configuration serverbound.
        ("configuration", "c2s", 0x00) => "Client Information",
        ("configuration", "c2s", 0x01) => "Cookie Response",
        ("configuration", "c2s", 0x02) => "Plugin Message",
        ("configuration", "c2s", 0x03) => "Acknowledge Finish Configuration",
        ("configuration", "c2s", 0x04) => "Keep Alive",
        ("configuration", "c2s", 0x05) => "Pong",
        ("configuration", "c2s", 0x06) => "Resource Pack Pop",
        ("configuration", "c2s", 0x07) => "Resource Pack Push",
        ("configuration", "c2s", 0x08) => "Known Packs",
        // Play serverbound (selected).
        ("play", "c2s", 0x00) => "Teleport Confirm",
        ("play", "c2s", 0x07) => "Chunk Batch Received",
        ("play", "c2s", 0x10) => "Keep Alive",
        ("play", "c2s", 0x18) => "Client Tick End",
        // Play clientbound (selected; many remain unnamed).
        ("play", "s2c", 0x00) => "Bundle Delimiter",
        ("play", "s2c", 0x2B) => "Login (Play)",
        _ => "?",
    }
}

pub fn run(path: &Path, ids_only: bool) {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("mc-capture: cannot open {}: {e}", path.display());
            std::process::exit(1);
        }
    };
    let reader = std::io::BufReader::new(file);
    let mut index = 0usize;
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("mc-capture: read error: {e}");
                break;
            }
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue; // header line or malformed
        };
        if v.get("format").and_then(Value::as_str) == Some("horizon-capture-v1") {
            println!("# capture: {} label={:?}", path.display(), v["label"]);
            continue;
        }
        index += 1;
        let dir = v["dir"].as_str().unwrap_or("?");
        let state = v["state"].as_str().unwrap_or("?");
        let id = v["id"].as_i64().unwrap_or(-1);
        let len = v["packet_len"].as_i64().unwrap_or(0);
        if ids_only {
            println!("{dir} {state} 0x{id:02X}");
            continue;
        }
        let hex = v["hex"].as_str().unwrap_or("");
        let preview_len = hex.len().min(96);
        let preview = if hex.len() > preview_len {
            format!("{}…", &hex[..preview_len])
        } else {
            hex.to_string()
        };
        let idx = index;
        let d = dir;
        let s = state;
        let pid = id;
        let l = len;
        let name = packet_name(state, i32::try_from(id).unwrap_or(-1), dir);
        println!("{idx:>5}  {d:<3} {s:<13} 0x{pid:02X}  {l:>7} B  {name}  {preview}");
    }
    let _ = (Direction::from_name("c2s"), State::from_name("login"));
}
