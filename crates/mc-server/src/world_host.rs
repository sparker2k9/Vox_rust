//! World hosting helpers: chunk streaming, block interaction packets.

use mc_protocol::cursor::PacketWriter;

/// A Game Event packet (Play CB 0x27).
pub fn game_event_packet(event: u8, value: f32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.u8(event).f32(value);
    w.finish()
}

/// A Set Center Chunk packet (Play CB 0x60).
pub fn center_chunk_packet(x: i32, z: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.varint(x).varint(z);
    w.finish()
}

/// A Block Update packet (Play CB 0x08): packed position + state id.
pub fn block_update_packet(x: i32, y: i32, z: i32, state: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    let packed =
        ((x as i64 & 0x3FF_FFFF) << 38) | ((z as i64 & 0x3FF_FFFF) << 12) | (y as i64 & 0xFFF);
    w.i64(packed).varint(state);
    w.finish()
}

/// An Acknowledge Block Change packet (Play CB 0x04): the sequence id.
pub fn block_change_ack(sequence: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.varint(sequence);
    w.finish()
}

/// A decoded Player Action (Play SB 0x29).
pub struct PlayerAction {
    pub status: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub sequence: i32,
}

/// Decodes a Player Action payload: status, packed position, face,
/// sequence.
pub fn decode_player_action(body: &[u8]) -> Option<PlayerAction> {
    let mut p = mc_protocol::cursor::PacketCursor::new(body);
    let status = p.varint().ok()?;
    let packed = p.i64().ok()?;
    let x = (packed >> 38) as i32;
    let y = (packed & 0xFFF) as i32;
    let z = ((packed << 26) >> 38) as i32;
    let y = if y >= 2048 { y - 4096 } else { y };
    let _face = p.varint().ok()?;
    let sequence = p.varint().ok()?;
    Some(PlayerAction {
        status,
        x,
        y,
        z,
        sequence,
    })
}

/// A decoded Use Item On (Play SB 0x42).
pub struct UseItemOn {
    pub hand: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub sequence: i32,
}

/// Decodes a Use Item On payload: hand, packed position, face, cursor
/// offsets, inside-block bool, world-border bool, sequence.
pub fn decode_use_item_on(body: &[u8]) -> Option<UseItemOn> {
    let mut p = mc_protocol::cursor::PacketCursor::new(body);
    let hand = p.varint().ok()?;
    let packed = p.i64().ok()?;
    let x = (packed >> 38) as i32;
    let y = (packed & 0xFFF) as i32;
    let z = ((packed << 26) >> 38) as i32;
    let y = if y >= 2048 { y - 4096 } else { y };
    let _face = p.varint().ok()?;
    let _cx = p.f32().ok()?;
    let _cy = p.f32().ok()?;
    let _cz = p.f32().ok()?;
    let _inside_block = p.bool().ok()?;
    let _world_border = p.bool().ok()?;
    let sequence = p.varint().ok()?;
    Some(UseItemOn {
        hand,
        x,
        y,
        z,
        sequence,
    })
}
