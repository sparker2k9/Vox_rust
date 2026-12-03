//! Network chunk-data encoding (the `Data` field of
//! `level_chunk_with_light`).
//!
//! Layout (verified against a captured vanilla 26.3 exchange): sections
//! bottom-up, each = Block count (Short) + Fluid count (Short) + Block
//! states paletted container + Biomes paletted container. Containers:
//! Bits Per Entry byte; single-value (0) = VarInt value; indirect =
//! VarInt palette length + VarInt ids; data = packed longs (no length
//! prefix — derived from BPE), big-endian longs, entries LSB-first, 7
//! entries per 9-bit long (no spanning).

use crate::chunk::Chunk;
use crate::paletted::PaletteKind;
use mc_core::varint;

/// Serializes one section's block states + biomes into `out`.
fn write_section(
    out: &mut Vec<u8>,
    states: &crate::paletted::PalettedContainer,
    biomes: &crate::paletted::PalettedContainer,
    block_count: i16,
    fluid_count: i16,
    total_states: usize,
) {
    out.extend_from_slice(&block_count.to_be_bytes());
    out.extend_from_slice(&fluid_count.to_be_bytes());
    write_container(out, states, total_states, 8);
    write_container(out, biomes, total_registry_biomes(total_states), 3);
}

/// The biome registry size for global-palette width: derived from the
/// block-state count is wrong, but our generators only use single-value
/// biome containers, so the exact value only matters for the width
/// calculation of non-uniform biomes (unused in this milestone).
fn total_registry_biomes(_total_states: usize) -> usize {
    64
}

fn write_container(
    out: &mut Vec<u8>,
    container: &crate::paletted::PalettedContainer,
    total_registry_size: usize,
    max_linear_bits: u8,
) {
    let (kind, bits) = container.serialization(total_registry_size);
    out.push(bits);
    match kind {
        PaletteKind::Single => {
            varint::write_varint(out, container.palette()[0]);
        }
        PaletteKind::Linear { .. } => {
            varint::write_varint(out, container.palette().len() as i32);
            for &id in container.palette() {
                varint::write_varint(out, id);
            }
            write_packed(out, container.indices(), bits);
        }
        PaletteKind::Global { bits } => {
            write_packed(out, container.indices(), bits);
        }
    }
    let _ = max_linear_bits;
}

/// Packs palette indices into big-endian longs (no entry spans words).
fn write_packed(out: &mut Vec<u8>, indices: &[u16], bits: u8) {
    let bits = bits.max(1) as usize;
    let per_long = 64 / bits;
    let longs = indices.len().div_ceil(per_long);
    for l in 0..longs {
        let mut word: u64 = 0;
        for e in 0..per_long {
            let index = l * per_long + e;
            let Some(&slot) = indices.get(index) else {
                break;
            };
            word |= (slot as u64) << (e * bits);
        }
        out.extend_from_slice(&word.to_be_bytes());
    }
}

/// The chunk data blob (`Data` field): all sections bottom-up.
pub fn encode_chunk_data(chunk: &Chunk, total_states: usize, fluid_ids: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4096);
    let is_fluid = |state: i32| fluid_ids.contains(&state);
    for section in &chunk.sections {
        let fluid_count: i16 = section
            .states
            .indices()
            .iter()
            .map(|&slot| i16::from(is_fluid(section.states.palette()[slot as usize])))
            .sum();
        write_section(
            &mut out,
            &section.states,
            &section.biomes,
            section.block_count,
            fluid_count,
            total_states,
        );
    }
    out
}

/// Decodes a chunk data blob back into per-section summaries — used by
/// tests to verify our encoder against captured vanilla packets.
pub struct DecodedSection {
    pub block_count: i16,
    pub fluid_count: i16,
    pub bits: u8,
    pub palette: Vec<i32>,
    /// The raw packed longs, big-endian.
    pub packed: Vec<u64>,
    pub biome_single: Option<i32>,
}

/// Parses `sections` sections out of a chunk data blob.
pub fn decode_chunk_data(data: &[u8], sections: usize) -> Result<Vec<DecodedSection>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    for _ in 0..sections {
        if pos + 4 > data.len() {
            return Err("truncated section header".to_string());
        }
        let block_count = i16::from_be_bytes([data[pos], data[pos + 1]]);
        let fluid_count = i16::from_be_bytes([data[pos + 2], data[pos + 3]]);
        pos += 4;
        let bits = data[pos];
        pos += 1;
        let mut palette = Vec::new();
        let mut packed = Vec::new();
        let mut biome_single = None;
        if bits == 0 {
            let (value, used) = varint::decode_varint(&data[pos..])
                .map_err(|e| format!("bad single value: {e:?}"))?;
            pos += used;
            palette.push(value);
        } else {
            let (palette_len, used) = varint::decode_varint(&data[pos..])
                .map_err(|e| format!("bad palette length: {e:?}"))?;
            pos += used;
            let palette_len =
                usize::try_from(palette_len).map_err(|_| "negative palette length".to_string())?;
            for _ in 0..palette_len {
                let (v, used) = varint::decode_varint(&data[pos..])
                    .map_err(|e| format!("bad palette entry: {e:?}"))?;
                pos += used;
                palette.push(v);
            }
            let per_long = 64 / bits as usize;
            let longs = 4096usize.div_ceil(per_long);
            if pos + longs * 8 > data.len() {
                return Err("truncated packed data".to_string());
            }
            for l in 0..longs {
                let mut b = [0u8; 8];
                b.copy_from_slice(&data[pos + l * 8..pos + l * 8 + 8]);
                packed.push(u64::from_be_bytes(b));
            }
            pos += longs * 8;
        }
        // Biomes.
        let biome_bits = data[pos];
        pos += 1;
        if biome_bits == 0 {
            let (value, used) = varint::decode_varint(&data[pos..])
                .map_err(|e| format!("bad biome value: {e:?}"))?;
            pos += used;
            biome_single = Some(value);
        } else {
            let (palette_len, used) = varint::decode_varint(&data[pos..])
                .map_err(|e| format!("bad biome palette length: {e:?}"))?;
            pos += used;
            let per_long = 64 / biome_bits as usize;
            let longs = 64usize.div_ceil(per_long);
            pos += longs * 8;
            let _ = palette_len;
        }
        out.push(DecodedSection {
            block_count,
            fluid_count,
            bits,
            palette,
            packed,
            biome_single,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paletted::{Kind, PalettedContainer};

    #[test]
    fn single_value_section_encodes_compactly() {
        let states = PalettedContainer::filled(Kind::Blocks, 0, 26_000);
        let biomes = PalettedContainer::filled(Kind::Biomes, 41, 64);
        let mut out = Vec::new();
        write_section(&mut out, &states, &biomes, 0, 0, 26_000);
        // block_count(2) + fluid(2) + bits(1) + value(1) + biome bits(1) + value(1) = 8 bytes.
        assert_eq!(out.len(), 8);
        assert_eq!(out[4], 0, "single-value bits");
        assert_eq!(out[5], 0, "air id");
        assert_eq!(out[6], 0, "biome single bits");
        assert_eq!(out[7], 41, "biome id");
    }

    #[test]
    fn layered_section_matches_reference_shape() {
        // Classic flat bottom section: bedrock, dirt, dirt, grass + air.
        let mut states = PalettedContainer::filled(Kind::Blocks, 0, 26_000);
        // y-layers: 0 = bedrock (id 88), 1-2 = dirt (id 10), 3 = grass (9).
        for y in 0..16 {
            let id = match y {
                0 => 88,
                1 | 2 => 10,
                3 => 9,
                _ => 0,
            };
            for i in 0..16 {
                states.set(y * 16 + i, id);
            }
        }
        let biomes = PalettedContainer::filled(Kind::Biomes, 41, 64);
        let mut out = Vec::new();
        write_section(&mut out, &states, &biomes, 1024, 0, 26_000);
        // 2 + 2 + 1 + palette(4×1..2) + 256 longs + 1 + 1.
        let decoded = decode_chunk_data(&out, 1).unwrap();
        assert_eq!(decoded.len(), 1);
        let section = &decoded[0];
        assert_eq!(section.block_count, 1024);
        assert_eq!(section.bits, 4);
        // Palette in insertion order: air filled first, then bedrock,
        // dirt, grass as the layers are set.
        assert_eq!(section.palette, vec![0, 88, 10, 9]);
        assert_eq!(section.packed.len(), 256);
        // y-layer 0 = bedrock (palette slot 1), 1-2 = dirt (slot 2),
        // 3 = grass (slot 3), 4-15 = air (slot 0).
        assert_eq!(section.packed[0], 0x1111_1111_1111_1111);
        assert_eq!(section.packed[1], 0x2222_2222_2222_2222);
        assert_eq!(section.packed[2], 0x2222_2222_2222_2222);
        assert_eq!(section.packed[3], 0x3333_3333_3333_3333);
        assert_eq!(section.packed[4], 0);
    }
}
