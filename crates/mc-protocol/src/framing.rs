//! Packet framing: VarInt length-prefixed frames containing a packet id
//! and payload.
//!
//! In the handshake and status states (the ones Milestone 1 implements)
//! the wire format has been byte-stable across modern protocol versions:
//! every packet is a VarInt payload length followed by the payload, which
//! itself starts with a VarInt packet id. No compression and no
//! encryption apply to these states.

use std::io::{Read, Write};

use mc_core::varint;

use crate::error::{Error, Result};

/// Maximum accepted frame payload size. Vanilla allows up to 2 MiB once
/// compression is enabled, but status-state packets are tiny; a tight cap
/// keeps malformed clients from allocating on our behalf.
pub const MAX_FRAME_LEN: i32 = 65_536;

/// Packet ids used in the handshake state.
pub mod handshake_ids {
    /// The only handshake-state packet, sent by the client.
    pub const INTENTION: i32 = 0x00;
}

/// Packet ids used in the status state.
pub mod status_ids {
    /// Client -> server: request the status JSON blob.
    pub const STATUS_REQUEST: i32 = 0x00;
    /// Server -> client: the status JSON blob as one string.
    pub const STATUS_RESPONSE: i32 = 0x00;
    /// Client -> server: ping payload (any i64).
    pub const PING_REQUEST: i32 = 0x01;
    /// Server -> client: echo of the ping payload.
    pub const PONG_RESPONSE: i32 = 0x01;
}

/// One framed packet: the VarInt packet id and its body (the payload
/// *after* the id varint).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketFrame {
    pub id: i32,
    pub body: Vec<u8>,
}

impl PacketFrame {
    /// Builds a frame from a packet id and its body.
    pub fn new(id: i32, body: &[u8]) -> Self {
        PacketFrame {
            id,
            body: body.to_vec(),
        }
    }

    /// Serializes the frame (length prefix + id + body) into `out`.
    pub fn write_to(&self, writer: &mut impl Write) -> Result<()> {
        let len = varint::varint_len(self.id) + self.body.len();
        varint::write_varint_to(writer, len as i32)?;
        varint::write_varint_to(writer, self.id)?;
        writer.write_all(&self.body)?;
        Ok(())
    }

    /// The serialized frame including its length prefix.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(varint::varint_len(self.id) + self.body.len() + 5);
        varint::write_varint(
            &mut out,
            (varint::varint_len(self.id) + self.body.len()) as i32,
        );
        varint::write_varint(&mut out, self.id);
        out.extend_from_slice(&self.body);
        out
    }
}

/// Reads one frame from a stream: a VarInt length, then that many bytes,
/// decoded into [`PacketFrame`].
pub fn read_frame(reader: &mut impl Read) -> Result<PacketFrame> {
    let len = varint::read_varint_from(reader)?;
    if !(0..=MAX_FRAME_LEN).contains(&len) {
        return Err(Error::FrameTooLong {
            len,
            max: MAX_FRAME_LEN,
        });
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload)?;
    let (id, id_len) = varint::decode_varint(&payload)?;
    Ok(PacketFrame {
        id,
        body: payload[id_len..].to_vec(),
    })
}

/// Splits a decoded payload into (id, body) without reallocating.
pub fn split_payload(payload: &[u8]) -> Result<(i32, &[u8])> {
    let (id, used) = varint::decode_varint(payload)?;
    Ok((id, &payload[used..]))
}
