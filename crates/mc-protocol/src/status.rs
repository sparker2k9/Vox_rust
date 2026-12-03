//! The status response JSON blob and the ping/pong payloads.
//!
//! The status response is a JSON object; the vanilla client reads
//! `version.name`, `version.protocol`, `players.max`, `players.online`
//! and `description`. The output shape is byte-aligned with the vanilla
//! 26.3 server's captured response: keys in the order
//! `description` / `players` (`max`, `online`) / `version`, and the MOTD
//! as a **bare string** description (the form the vanilla server emits
//! and the 26.3 client demonstrably accepts).

use serde_json::{json, Value as Json};

use crate::error::Result;

/// Builds the status response JSON string.
///
/// `protocol` should be the server's own protocol number when the
/// installed game's version was discovered, or the *connecting client's*
/// protocol number as a fallback so the server list still shows the
/// server as compatible.
pub fn status_response_json(
    version_name: &str,
    protocol: i32,
    players_online: i32,
    players_max: i32,
    motd: &str,
) -> Result<String> {
    let body = json!({
        "description": motd,
        "players": {
            "max": players_max,
            "online": players_online,
        },
        "version": {
            "name": version_name,
            "protocol": protocol,
        },
    });
    Ok(serde_json::to_string(&body)?)
}

/// Decodes a status response JSON string (used by tests and future client
/// tooling).
pub fn parse_status_response(json_str: &str) -> Result<Json> {
    Ok(serde_json::from_str(json_str)?)
}

/// Decodes a ping request payload: a single big-endian i64.
pub fn decode_ping(payload: &[u8]) -> Option<i64> {
    if payload.len() != 8 {
        return None;
    }
    Some(i64::from_be_bytes([
        payload[0], payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
        payload[7],
    ]))
}

/// Encodes a pong response payload: the same big-endian i64.
pub fn encode_pong(payload: i64) -> Vec<u8> {
    payload.to_be_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_json_matches_vanilla_26_3_response() {
        // Byte-for-byte the shape captured from the vanilla 26.3 server:
        // bare-string description, alphabetical top-level keys.
        let out = status_response_json("26.3", 777, 0, 5, "Horizon capture sandbox").unwrap();
        assert_eq!(
            out,
            "{\"description\":\"Horizon capture sandbox\",\"players\":{\"max\":5,\"online\":0},\"version\":{\"name\":\"26.3\",\"protocol\":777}}"
        );
    }

    #[test]
    fn status_json_escapes_motd() {
        let out = status_response_json("26.3", 1, 0, 20, "line1\nline2 \"quoted\"").unwrap();
        let parsed: Json = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["description"], json!("line1\nline2 \"quoted\""));
    }

    #[test]
    fn ping_pong_round_trip() {
        let payload = 0x0123_4567_89AB_CDEFu64 as i64;
        let encoded = encode_pong(payload);
        assert_eq!(decode_ping(&encoded), Some(payload));
        assert_eq!(decode_ping(&[]), None);
        assert_eq!(decode_ping(&[0; 7]), None);
    }
}
