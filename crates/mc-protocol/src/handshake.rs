//! The handshake packet and the status-state packets.

use std::io::Read;

use mc_core::varint;

use crate::error::{Error, Result};

/// What the client wants to do after the handshake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextState {
    /// Server-list ping and status query.
    Status,
    /// Login (Milestone 2).
    Login,
}

/// The `Handshake` (packet id 0x00, handshake state), historically called
/// "Intention" in newer protocol docs.
///
/// Wire layout (stable across modern versions):
/// `protocol_version: VarInt`, `server_address: String(255)`,
/// `server_port: u16`, `next_state: VarInt enum`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handshake {
    /// The client's protocol version number.
    pub protocol_version: i32,
    /// The address the client used to connect (for pings: the literal
    /// host it typed, or the address header of SRV records).
    pub server_address: String,
    /// The port the client used to connect.
    pub server_port: u16,
    /// What the client intends to do next.
    pub next_state: NextState,
}

impl Handshake {
    /// Maximum length of the server address string, enforced by the
    /// vanilla decoder.
    pub const MAX_ADDRESS_LEN: usize = 255;

    /// Decodes the handshake from a frame payload (id already consumed).
    pub fn decode(mut payload: impl Read) -> Result<Handshake> {
        let protocol_version = varint::read_varint_from(&mut payload)?;
        let address_len = read_string_len(&mut payload)?;
        let mut address_bytes = vec![0u8; address_len];
        std::io::Read::read_exact(&mut payload, &mut address_bytes)?;
        if address_bytes.len() > Self::MAX_ADDRESS_LEN {
            return Err(Error::InvalidUtf8);
        }
        let server_address = String::from_utf8(address_bytes).map_err(|_| Error::InvalidUtf8)?;
        let mut port_bytes = [0u8; 2];
        std::io::Read::read_exact(&mut payload, &mut port_bytes)?;
        let server_port = u16::from_be_bytes(port_bytes);
        let next_state_raw = varint::read_varint_from(&mut payload)?;
        let next_state = match next_state_raw {
            1 => NextState::Status,
            2 => NextState::Login,
            other => return Err(Error::InvalidNextState(other)),
        };
        Ok(Handshake {
            protocol_version,
            server_address,
            server_port,
            next_state,
        })
    }

    /// Encodes the handshake into a frame body (without the packet id).
    pub fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        varint::write_varint(&mut out, self.protocol_version);
        let address = self.server_address.as_bytes();
        varint::write_varint(&mut out, address.len() as i32);
        out.extend_from_slice(address);
        out.extend_from_slice(&self.server_port.to_be_bytes());
        varint::write_varint(
            &mut out,
            match self.next_state {
                NextState::Status => 1,
                NextState::Login => 2,
            },
        );
        out
    }
}

/// Reads a string's VarInt length prefix and validates it is in range.
fn read_string_len(payload: &mut impl Read) -> Result<usize> {
    let len = varint::read_varint_from(payload)?;
    // The protocol's strings are bounded by unsigned short semantics in
    // practice; 255 covers the handshake address, and anything above
    // i16::MAX is certainly malformed for this packet.
    if !(0..=i16::MAX as i32).contains(&len) {
        return Err(Error::InvalidUtf8);
    }
    Ok(len as usize)
}
