//! Block and section update packets, decoded into plain edits.
//!
//! Layouts are taken from the 26.3 client jar:
//!
//! * `ClientboundBlockUpdatePacket` — `[packed pos: Long][state: VarInt]`.
//! * `ClientboundSectionBlocksUpdatePacket` — `[SectionPos: Long][count:
//!   VarInt]` then `count` × `[state: VarInt << 12 | packed local pos:
//!   VarLong]`.
//!
//! `SectionPos` packs x in bits 42.., z in bits 20.., y in bits 0..12;
//! the per-block local position packs x in bits 8.., z in bits 4.., y in
//! bits 0..4 (all 4-bit fields).

use mc_core::varint;

/// One block change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockEdit {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub state: i32,
}

/// Decodes a single block update body.
pub fn decode_block_update(body: &[u8]) -> Result<BlockEdit, String> {
    let mut pos = 0usize;
    let packed = read_i64(body, &mut pos)?;
    let (x, y, z) = unpack_block_pos(packed);
    let state = read_varint(body, &mut pos)?;
    if pos != body.len() {
        return Err(format!("block update: {} trailing bytes", body.len() - pos));
    }
    Ok(BlockEdit { x, y, z, state })
}

/// Decodes a section blocks update body into individual block edits.
pub fn decode_section_blocks(body: &[u8]) -> Result<Vec<BlockEdit>, String> {
    let mut pos = 0usize;
    let section = read_i64(body, &mut pos)?;
    let section_x = (section >> 42) as i32;
    let section_y = ((section & 0xFFF) as i32) << 20 >> 20;
    let section_z = ((section << 22) >> 42) as i32;
    let count = read_varint(body, &mut pos)?;
    if count < 0 {
        return Err("section blocks: negative count".to_string());
    }
    let mut edits = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let entry = read_varlong(body, &mut pos)?;
        let state = (entry >> 12) as i32;
        let local = entry as u16;
        let lx = (local >> 8) & 15;
        let ly = local & 15;
        let lz = (local >> 4) & 15;
        edits.push(BlockEdit {
            x: section_x * 16 + lx as i32,
            y: section_y * 16 + ly as i32,
            z: section_z * 16 + lz as i32,
            state,
        });
    }
    if pos != body.len() {
        return Err(format!(
            "section blocks: {} trailing bytes",
            body.len() - pos
        ));
    }
    Ok(edits)
}

/// Packs a block position the way `BlockPos.asLong` does (x bits 38..,
/// z bits 12.., y bits 0..12).
pub fn pack_block_pos(x: i32, y: i32, z: i32) -> i64 {
    ((x as i64 & 0x3FF_FFFF) << 38) | ((z as i64 & 0x3FF_FFFF) << 12) | (y as i64 & 0xFFF)
}

/// Unpacks a `BlockPos.asLong` value.
pub fn unpack_block_pos(packed: i64) -> (i32, i32, i32) {
    let x = (packed >> 38) as i32;
    let y = ((packed & 0xFFF) as i32) << 20 >> 20;
    let z = ((packed << 26) >> 38) as i32;
    (x, y, z)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<i32, String> {
    let (value, used) =
        varint::decode_varint(&data[*pos..]).map_err(|e| format!("bad varint: {e:?}"))?;
    *pos += used;
    Ok(value)
}

fn read_varlong(data: &[u8], pos: &mut usize) -> Result<i64, String> {
    let (value, used) =
        varint::decode_varlong(&data[*pos..]).map_err(|e| format!("bad varlong: {e:?}"))?;
    *pos += used;
    Ok(value)
}

fn read_i64(data: &[u8], pos: &mut usize) -> Result<i64, String> {
    if *pos + 8 > data.len() {
        return Err("truncated long".to_string());
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&data[*pos..*pos + 8]);
    *pos += 8;
    Ok(i64::from_be_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_update_round_trips() {
        let mut body = Vec::new();
        body.extend_from_slice(&pack_block_pos(-17, -60, 33).to_be_bytes());
        varint::write_varint(&mut body, 9);
        let edit = decode_block_update(&body).unwrap();
        assert_eq!(
            edit,
            BlockEdit {
                x: -17,
                y: -60,
                z: 33,
                state: 9
            }
        );
    }

    #[test]
    fn section_blocks_matches_jar_packing() {
        // Section (2, -1, -3) with two edits: local (1,2,3) -> dirt and
        // local (15,15,15) -> air.
        let section = (2i64 << 42) | 0xFFF | ((-3i64 & 0x3F_FFFF) << 20);
        let mut body = Vec::new();
        body.extend_from_slice(&section.to_be_bytes());
        varint::write_varint(&mut body, 2);
        let entry0 = (10i64 << 12) | (((1 << 8) | 2 | (3 << 4)) as i64);
        let entry1 = ((15 << 8) | 15 | (15 << 4)) as i64;
        varint::write_varlong(&mut body, entry0);
        varint::write_varlong(&mut body, entry1);

        let edits = decode_section_blocks(&body).unwrap();
        assert_eq!(
            edits,
            vec![
                BlockEdit {
                    x: 2 * 16 + 1,
                    y: -16 + 2,
                    z: -3 * 16 + 3,
                    state: 10
                },
                BlockEdit {
                    x: 2 * 16 + 15,
                    y: -16 + 15,
                    z: -3 * 16 + 15,
                    state: 0
                },
            ]
        );
    }

    #[test]
    fn truncated_packets_are_rejected() {
        assert!(decode_block_update(&[0, 0]).is_err());
        assert!(decode_section_blocks(&[0, 0]).is_err());
    }
}
