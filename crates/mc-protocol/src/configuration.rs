//! Configuration-state packets (26.3, protocol 777). Layouts confirmed
//! against the captured vanilla exchange and the public protocol notes.

use crate::cursor::{PacketCursor, PacketWriter};
use crate::error::{Error, Result};

/// One entry of the known-packs negotiation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

impl KnownPack {
    pub fn new(namespace: &str, id: &str, version: &str) -> Self {
        KnownPack {
            namespace: namespace.to_string(),
            id: id.to_string(),
            version: version.to_string(),
        }
    }
}

/// Clientbound Select Known Packs: the server lists its data packs and
/// waits for the client's subset before finishing configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectKnownPacks {
    pub packs: Vec<KnownPack>,
}

impl SelectKnownPacks {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.varint(self.packs.len() as i32);
        for p in &self.packs {
            w.string(&p.namespace).string(&p.id).string(&p.version);
        }
        w.finish()
    }
}

/// Serverbound Known Packs: the client's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPacks {
    pub packs: Vec<KnownPack>,
}

impl KnownPacks {
    pub fn decode(mut payload: PacketCursor<'_>) -> Result<KnownPacks> {
        let count = payload.varint().map_err(Error::from)?;
        let count = usize::try_from(count).map_err(|_| Error::InvalidUtf8)?;
        if count > 64 {
            return Err(Error::InvalidUtf8);
        }
        let mut packs = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            let namespace = payload.string().map_err(Error::from)?;
            let id = payload.string().map_err(Error::from)?;
            let version = payload.string().map_err(Error::from)?;
            packs.push(KnownPack {
                namespace,
                id,
                version,
            });
        }
        Ok(KnownPacks { packs })
    }
}

/// Serverbound Client Information (locale, render distance, skin parts...).
/// The view distance feeds the chunk radius; parse failures degrade to
/// "unknown" instead of kicking the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientInformation {
    pub locale: String,
    pub view_distance: i8,
    pub chat_mode: i32,
    pub chat_colors: bool,
    pub displayed_skin_parts: u8,
    pub main_hand: i32,
    pub text_filtering: bool,
    pub allow_server_listings: bool,
    pub particle_status: i32,
}

impl ClientInformation {
    pub fn decode(mut payload: PacketCursor<'_>) -> Result<ClientInformation> {
        Ok(ClientInformation {
            locale: payload.string().map_err(Error::from)?,
            view_distance: payload.i8().map_err(Error::from)?,
            chat_mode: payload.varint().map_err(Error::from)?,
            chat_colors: payload.bool().map_err(Error::from)?,
            displayed_skin_parts: payload.u8().map_err(Error::from)?,
            main_hand: payload.varint().map_err(Error::from)?,
            text_filtering: payload.bool().map_err(Error::from)?,
            allow_server_listings: payload.bool().map_err(Error::from)?,
            particle_status: payload.varint().map_err(Error::from)?,
        })
    }
}

/// Clientbound Plugin Message (channel + opaque data), used for the
/// `minecraft:brand` exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginMessage {
    pub channel: String,
    pub data: Vec<u8>,
}

impl PluginMessage {
    pub fn brand(brand: &str) -> Self {
        let mut data = PacketWriter::new();
        data.string(brand);
        PluginMessage {
            channel: "minecraft:brand".to_string(),
            data: data.finish(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.string(&self.channel).bytes(&self.data);
        w.finish()
    }

    pub fn decode(mut payload: PacketCursor<'_>) -> Result<PluginMessage> {
        let channel = payload.string().map_err(Error::from)?;
        let data = payload.rest().to_vec();
        Ok(PluginMessage { channel, data })
    }
}

/// Decodes the brand from a plugin message payload, if present.
pub fn decode_brand(data: &[u8]) -> Option<String> {
    let mut cursor = PacketCursor::new(data);
    cursor.string().ok()
}

/// Clientbound Keep Alive / Ping and their serverbound answers.
pub mod keepalive {
    use crate::cursor::{PacketCursor, PacketWriter};

    pub fn encode_keep_alive(id: i64) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.i64(id);
        w.finish()
    }

    pub fn decode_keep_alive(body: &[u8]) -> Option<i64> {
        let mut c = PacketCursor::new(body);
        c.i64().ok()
    }

    pub fn encode_ping(id: i32) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.i32(id);
        w.finish()
    }

    pub fn decode_ping(body: &[u8]) -> Option<i32> {
        let mut c = PacketCursor::new(body);
        c.i32().ok()
    }
}

/// NBT text component helpers for configuration/play Disconnects (the
/// wire value is a network-NBT text component; a plain-text reason is a
/// bare string tag).
pub mod disconnect {
    use mc_nbt::Value as NbtValue;

    /// Encodes a plain-text reason as a network-NBT text component.
    pub fn encode_reason(reason: &str) -> Vec<u8> {
        let mut buf = Vec::new();
        // Plain-text components serialize as a bare string tag.
        if mc_nbt::write_network_to(&mut buf, &NbtValue::String(reason.to_string())).is_err() {
            return Vec::new();
        }
        buf
    }

    /// Decodes a disconnect component into human-readable text.
    pub fn decode_reason(body: &[u8]) -> Option<String> {
        let value = mc_nbt::from_network_bytes(body).ok()?;
        match &value {
            NbtValue::String(s) => Some(s.clone()),
            NbtValue::Compound(c) => {
                if let Some(NbtValue::String(t)) = c.get("translate") {
                    Some(t.clone())
                } else if let Some(NbtValue::String(t)) = c.get("text") {
                    Some(t.clone())
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_known_packs_encode_matches_capture() {
        // Captured vanilla packet (id varint excluded): one pack
        // minecraft/core/26.3.
        let packet = SelectKnownPacks {
            packs: vec![KnownPack::new("minecraft", "core", "26.3")],
        };
        let encoded = packet.encode();
        let expected: Vec<u8> = [
            &[0x01, 0x09][..],
            b"minecraft".as_slice(),
            &[0x04],
            b"core".as_slice(),
            &[0x04],
            b"26.3".as_slice(),
        ]
        .concat();
        assert_eq!(encoded, expected);
    }

    #[test]
    fn known_packs_round_trip() {
        let packet = KnownPacks {
            packs: vec![KnownPack::new("minecraft", "core", "26.3")],
        };
        let mut w = PacketWriter::new();
        w.varint(1)
            .string("minecraft")
            .string("core")
            .string("26.3");
        let payload = w.finish();
        let decoded = KnownPacks::decode(PacketCursor::new(&payload)).unwrap();
        assert_eq!(decoded, packet);
        // Empty list (what the capture bot answers).
        let mut w = PacketWriter::new();
        w.varint(0);
        let payload = w.finish();
        assert_eq!(
            KnownPacks::decode(PacketCursor::new(&payload))
                .unwrap()
                .packs,
            Vec::new()
        );
    }

    #[test]
    fn client_information_round_trip() {
        let mut w = PacketWriter::new();
        w.string("en_us").i8(12).varint(0).bool(true).u8(0x7F);
        w.varint(1).bool(false).bool(true).varint(0);
        let payload = w.finish();
        let decoded = ClientInformation::decode(PacketCursor::new(&payload)).unwrap();
        assert_eq!(decoded.locale, "en_us");
        assert_eq!(decoded.view_distance, 12);
        assert_eq!(decoded.displayed_skin_parts, 0x7F);
    }

    #[test]
    fn brand_message_round_trip() {
        let message = PluginMessage::brand("Horizon");
        let encoded = message.encode();
        let decoded = PluginMessage::decode(PacketCursor::new(&encoded)).unwrap();
        assert_eq!(decoded.channel, "minecraft:brand");
        assert_eq!(decode_brand(&decoded.data).as_deref(), Some("Horizon"));
    }

    #[test]
    fn disconnect_nbt_round_trip() {
        let body = disconnect::encode_reason("Horizon: closing");
        assert_eq!(
            disconnect::decode_reason(&body).as_deref(),
            Some("Horizon: closing")
        );
        // Wire shape: string tag with no name (0x08, len, text).
        assert_eq!(body[0], 0x08);
    }
}
