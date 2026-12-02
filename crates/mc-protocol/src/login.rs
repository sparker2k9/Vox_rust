//! Login-state packets (26.3, protocol 777).
//!
//! Layouts are capture-confirmed: Login Start and Login Success bytes
//! re-encode identically to the captured vanilla exchange (see
//! docs/m2-differences.md). The login-state Disconnect reason is the
//! *JSON* text component (a bare string); configuration/play use NBT.

use mc_core::uuid::Uuid;

use crate::cursor::{PacketCursor, PacketWriter};
use crate::error::{Error, Result};

/// Serverbound Login Start: the client's chosen name and its self-declared
/// UUID (ignored by the offline-mode server, which derives its own).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginStart {
    pub name: String,
    pub uuid: Uuid,
}

impl LoginStart {
    pub fn decode(mut payload: PacketCursor<'_>) -> Result<LoginStart> {
        let name = payload.string().map_err(Error::from)?;
        if name.len() > 16 {
            return Err(Error::InvalidUtf8);
        }
        let bytes: [u8; 16] = payload
            .bytes(16)
            .map_err(Error::from)?
            .try_into()
            .expect("16 bytes");
        Ok(LoginStart {
            name,
            uuid: Uuid::from_bytes(bytes),
        })
    }
}

/// One Game Profile property (offline-mode logins carry none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

/// Clientbound Login Success: the resolved Game Profile plus a fresh
/// Session ID UUID (capture: a random 16-byte value follows the profile).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginSuccess {
    pub uuid: Uuid,
    pub name: String,
    pub properties: Vec<ProfileProperty>,
    pub session_id: Uuid,
}

impl LoginSuccess {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.bytes(&self.uuid.as_bytes());
        w.string(&self.name);
        w.varint(self.properties.len() as i32);
        for p in &self.properties {
            w.string(&p.name).string(&p.value);
            match &p.signature {
                Some(sig) => {
                    w.bool(true);
                    w.string(sig);
                }
                None => {
                    w.bool(false);
                }
            }
        }
        w.bytes(&self.session_id.as_bytes());
        w.finish()
    }
}

/// Clientbound Set Compression: threshold in bytes; after this packet the
/// compressed framing applies. A negative threshold disables compression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetCompression {
    pub threshold: i32,
}

impl SetCompression {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.varint(self.threshold);
        w.finish()
    }
}

/// Clientbound login Disconnect. `reason` is the pre-encoded JSON text
/// component (a bare JSON string value on the wire).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginDisconnect {
    pub reason_json: String,
}

impl LoginDisconnect {
    pub fn new(reason: &str) -> Self {
        LoginDisconnect {
            reason_json: serde_json::to_string(reason).unwrap_or_else(|_| "\"\"".to_string()),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.string(&self.reason_json);
        w.finish()
    }
}

/// Decodes a login-state Disconnect payload into human-readable text for
/// logging (the wire value is a JSON text component).
pub fn decode_disconnect_text(body: &[u8]) -> Option<String> {
    let mut cursor = PacketCursor::new(body);
    let json = cursor.string().ok()?;
    let value: serde_json::Value = serde_json::from_str(&json).ok()?;
    Some(
        value["text"]
            .as_str()
            .map(str::to_string)
            .unwrap_or(json),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_start_decode() {
        // Captured vanilla exchange: name "HorizonBot" + offline UUID.
        let mut payload = PacketWriter::new();
        payload.string("HorizonBot");
        payload.bytes(&Uuid::offline_player_uuid("HorizonBot").as_bytes());
        let decoded = LoginStart::decode(PacketCursor::new(&payload.finish())).unwrap();
        assert_eq!(decoded.name, "HorizonBot");
        assert_eq!(decoded.uuid, Uuid::offline_player_uuid("HorizonBot"));
    }

    #[test]
    fn login_start_rejects_long_names() {
        let mut payload = PacketWriter::new();
        payload.string("x".repeat(20).as_str());
        payload.bytes(&[0u8; 16]);
        assert!(LoginStart::decode(PacketCursor::new(&payload.finish())).is_err());
    }

    #[test]
    fn login_success_encode_matches_capture() {
        // Values captured from the vanilla 26.3 exchange (bot login).
        let uuid = Uuid::from_u128(0x6c974274_2340_31b7_a0a1_632e57340908);
        let session_id = Uuid::from_u128(0xbdff2652_0a43_466e_8a66_d9d05d21174a);
        let success = LoginSuccess {
            uuid,
            name: "HorizonBot".to_string(),
            properties: Vec::new(),
            session_id,
        };
        let encoded = success.encode();
        let mut expected = Vec::new();
        expected.extend_from_slice(&uuid.as_bytes());
        expected.push(0x0a); // name length
        expected.extend_from_slice(b"HorizonBot");
        expected.push(0x00); // empty properties array
        expected.extend_from_slice(&session_id.as_bytes());
        assert_eq!(encoded, expected);
    }

    #[test]
    fn set_compression_encode() {
        assert_eq!(SetCompression { threshold: 256 }.encode(), vec![0x80, 0x02]);
        assert_eq!(SetCompression { threshold: 0 }.encode(), vec![0x00]);
    }
}
