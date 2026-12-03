//! Light data for the `level_chunk_with_light` packet.
//!
//! 26.3 layout (verified against the client jar's
//! `ClientboundLightUpdatePacketData.STREAM_CODEC` and two captured
//! vanilla worlds):
//!
//! ```text
//! skyYMask, blockYMask, emptySkyYMask, emptyBlockYMask : BitSet
//!     BitSet = VarInt byte length + little-endian bits, trailing zeros trimmed
//! skyUpdates, blockUpdates : VarInt count + (VarInt 2048 + 2048 bytes) each
//! ```
//!
//! There is **no** trust-edges byte in 26.3 (the older 7-byte all-zero
//! form is wrong and crashes the client with "1 bytes extra").
//!
//! Semantics (`ClientPacketListener.readSectionList`): a section with its
//! bit in the update mask consumes one 2048-byte array from the list; a
//! section with its bit in the empty mask is reset to an all-zero layer;
//! sections mentioned by neither keep the light engine default — 15 for
//! sky, 0 for block. So a fully-lit chunk is exactly six zero bytes.

use crate::chunk::{Chunk, MIN_SECTION, SECTION_COUNT};
use mc_core::varint;

/// Light sections cover the world height plus one padding section on each
/// side (`LevelLightEngine.getLightSectionCount` = sections + 2).
pub const LIGHT_SECTION_COUNT: usize = SECTION_COUNT + 2;
/// Y index of the lowest light section (one below the lowest world
/// section).
pub const MIN_LIGHT_SECTION: i32 = MIN_SECTION - 1;
/// Bytes per light section: 4096 voxels at 4 bits each.
pub const LAYER_BYTES: usize = 2048;

/// Encodes the complete light payload for a chunk.
///
/// Sky light follows vanilla's rule for the simple generators: a voxel is
/// lit (15) when it lies above its column's highest non-air block, and
/// dark (0) otherwise; an empty column is fully lit. Block light is zero
/// everywhere.
///
/// Per section: all-dark sections are named in the empty-sky mask, mixed
/// sections carry an explicit array, and all-lit sections are omitted so
/// the client's light engine defaults them to 15. That is the canonical
/// minimal encoding — byte-identical to vanilla for neighbour chunks, and
/// semantically identical for the first chunk (vanilla sometimes sends an
/// explicit all-zero array where the empty mask suffices; its choice
/// depends on its internal lighting cache, not on the protocol).
pub fn encode_light(chunk: &Chunk) -> Vec<u8> {
    let mut sky_mask = Vec::new();
    let mut empty_sky = Vec::new();
    let mut sky_arrays = Vec::new();

    for li in 0..LIGHT_SECTION_COUNT {
        let base_y = (MIN_LIGHT_SECTION + li as i32) * 16;
        let mut layer = vec![0u8; LAYER_BYTES];
        let mut any_lit = false;
        let mut any_dark = false;
        for z in 0..16i32 {
            for x in 0..16i32 {
                let surface = chunk.surface_heights[(x + z * 16) as usize];
                for ly in 0..16i32 {
                    if surface == i32::MIN || base_y + ly > surface {
                        any_lit = true;
                        let index = (ly * 256 + z * 16 + x) as usize;
                        layer[index / 2] |= 15 << ((index % 2) * 4);
                    } else {
                        any_dark = true;
                    }
                }
            }
        }
        if !any_lit {
            empty_sky.push(li);
        } else if any_dark {
            sky_mask.push(li);
            sky_arrays.push(layer);
        }
        // All-lit: implicit 15 from the client's light engine.
    }

    let mut out = Vec::with_capacity(16 + sky_arrays.len() * LAYER_BYTES);
    write_bitset(&mut out, &sky_mask);
    write_bitset(&mut out, &[]); // block mask: no explicit block light
    write_bitset(&mut out, &empty_sky);
    write_bitset(&mut out, &[]); // empty block mask: default is already 0
    varint::write_varint(&mut out, sky_arrays.len() as i32);
    for layer in &sky_arrays {
        varint::write_varint(&mut out, LAYER_BYTES as i32);
        out.extend_from_slice(layer);
    }
    varint::write_varint(&mut out, 0); // block updates: none
    out
}

/// Serializes a `BitSet`: VarInt byte length then little-endian bits with
/// trailing zero bytes trimmed (`java.util.BitSet.toByteArray`).
fn write_bitset(out: &mut Vec<u8>, bits: &[usize]) {
    let len = bits.last().map_or(0, |&b| b / 8 + 1);
    varint::write_varint(out, len as i32);
    let mut bytes = vec![0u8; len];
    for &bit in bits {
        bytes[bit / 8] |= 1 << (bit % 8);
    }
    out.extend_from_slice(&bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_bitset(buf: &[u8], pos: &mut usize) -> Vec<usize> {
        let (len, used) = varint::decode_varint(&buf[*pos..]).unwrap();
        *pos += used;
        let len = len as usize;
        let raw = &buf[*pos..*pos + len];
        *pos += len;
        (0..len * 8)
            .filter(|i| raw[i / 8] >> (i % 8) & 1 == 1)
            .collect()
    }

    #[test]
    fn void_chunk_is_six_zero_bytes() {
        let chunk = Chunk::empty(0, 0, 0, 59, 64);
        let light = encode_light(&chunk);
        assert_eq!(light, vec![0u8; 6]);
    }

    #[test]
    fn flat_chunk_matches_vanilla_shape() {
        let mut chunk = Chunk::empty(0, 0, 0, 41, 64);
        // bedrock -64, dirt -63/-62, grass -61 in section y=-4.
        let bottom = &mut chunk.sections[0];
        for y in 0..16usize {
            let state = match y {
                0 => 88,
                1 | 2 => 10,
                3 => 9,
                _ => 0,
            };
            for i in 0..256 {
                bottom.states.set(y * 256 + i, state);
            }
        }
        chunk.recompute_all_surfaces();

        let light = encode_light(&chunk);
        let mut pos = 0usize;
        let sky_mask = parse_bitset(&light, &mut pos);
        let block_mask = parse_bitset(&light, &mut pos);
        let empty_sky = parse_bitset(&light, &mut pos);
        let empty_block = parse_bitset(&light, &mut pos);
        assert_eq!(sky_mask, vec![1], "section y=-4 is mixed");
        assert!(block_mask.is_empty());
        assert_eq!(empty_sky, vec![0], "section y=-5 is all dark");
        assert!(empty_block.is_empty());

        let (count, used) = varint::decode_varint(&light[pos..]).unwrap();
        pos += used;
        assert_eq!(count, 1, "one explicit sky array");
        let (len, used) = varint::decode_varint(&light[pos..]).unwrap();
        pos += used;
        assert_eq!(len as usize, LAYER_BYTES);
        let layer = &light[pos..pos + LAYER_BYTES];
        pos += LAYER_BYTES;

        // 4 dark layers (y=-64..-61) then 12 lit layers (y=-60..-49).
        assert_eq!(layer.iter().filter(|&&b| b == 0xff).count(), 1536);
        assert_eq!(layer.iter().filter(|&&b| b == 0x00).count(), 512);
        // Local y=0 (world -64, bedrock) is dark; y=4 (world -60) is lit.
        assert_eq!(layer[0], 0x00);
        assert_eq!(layer[4 * 128], 0xff);

        let (block_count, used) = varint::decode_varint(&light[pos..]).unwrap();
        pos += used;
        assert_eq!(block_count, 0);
        assert_eq!(pos, light.len(), "no trailing bytes");
    }
}
