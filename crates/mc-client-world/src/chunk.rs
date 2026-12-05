//! Client-side chunk decoding: the `level_chunk_with_light` body and the
//! light payload, converted into section containers plus nibble light.
//!
//! The wire format itself is the one `mc-world::network` writes and
//! `mc-world::light` documents; this module is the read side for the
//! client, with its own palette handling so a malformed packet can be
//! rejected without panicking.

use mc_core::varint;
use mc_world::chunk::{Chunk, MIN_SECTION, SECTION_COUNT};
use mc_world::light::{LAYER_BYTES, LIGHT_SECTION_COUNT, MIN_LIGHT_SECTION};
use mc_world::paletted::{Kind, PalettedContainer};

/// One decoded section of a client chunk.
#[derive(Clone, Debug)]
pub struct ClientSection {
    pub block_count: i16,
    pub fluid_count: i16,
    pub states: PalettedContainer,
    pub biomes: PalettedContainer,
    /// Sky light nibbles, 4096 values 0–15 in the wire order
    /// (`y * 256 + z * 16 + x`).
    pub sky_light: Vec<u8>,
    /// Block light nibbles, same layout.
    pub block_light: Vec<u8>,
}

/// A chunk as the client keeps it.
#[derive(Clone, Debug)]
pub struct ClientChunk {
    pub x: i32,
    pub z: i32,
    pub sections: Vec<ClientSection>,
    /// Highest non-air block y per column; `i32::MIN` for empty columns.
    pub surface_heights: [i32; 256],
    /// Whether the chunk was decoded from a network packet (as opposed to
    /// built empty for a missing neighbour).
    pub loaded: bool,
}

impl ClientChunk {
    /// An all-air chunk used as a stand-in for missing neighbours while
    /// meshing. It is never marked loaded.
    pub fn empty(x: i32, z: i32) -> ClientChunk {
        let mut sections = Vec::with_capacity(SECTION_COUNT);
        for _ in 0..SECTION_COUNT {
            sections.push(ClientSection {
                block_count: 0,
                fluid_count: 0,
                states: PalettedContainer::filled(Kind::Blocks, 0, 0),
                biomes: PalettedContainer::filled(Kind::Biomes, 0, 0),
                sky_light: vec![0xFF; LAYER_BYTES],
                block_light: vec![0; LAYER_BYTES],
            });
        }
        ClientChunk {
            x,
            z,
            sections,
            surface_heights: [i32::MIN; 256],
            loaded: false,
        }
    }

    /// World y of the lowest block.
    pub fn min_y() -> i32 {
        MIN_SECTION * 16
    }

    /// Block state id at world coordinates. Out-of-range y reads as air
    /// (state 0), which is also what the mesher wants at the world edges.
    pub fn block(&self, x: i32, y: i32, z: i32) -> i32 {
        if !(Self::min_y()..Self::min_y() + (SECTION_COUNT as i32) * 16).contains(&y) {
            return 0;
        }
        let section = &self.sections[((y - Self::min_y()) / 16) as usize];
        section.states.get(voxel_index(x, y, z))
    }

    /// Sky light (0–15) at world coordinates; 15 above the world and for
    /// unloaded sections, matching the client light-engine defaults.
    pub fn sky_light(&self, x: i32, y: i32, z: i32) -> u8 {
        self.light_at(x, y, z, true)
    }

    /// Block light (0–15) at world coordinates.
    pub fn block_light(&self, x: i32, y: i32, z: i32) -> u8 {
        self.light_at(x, y, z, false)
    }

    fn light_at(&self, x: i32, y: i32, z: i32, sky: bool) -> u8 {
        let low = Self::min_y();
        let high = Self::min_y() + (SECTION_COUNT as i32) * 16;
        if y >= high {
            return if sky { 15 } else { 0 };
        }
        if y < low {
            return 0;
        }
        let index = voxel_index(x, y, z);
        let section = &self.sections[((y - low) / 16) as usize];
        let layer = if sky {
            &section.sky_light
        } else {
            &section.block_light
        };
        let byte = layer[index / 2];
        if index.is_multiple_of(2) {
            byte & 15
        } else {
            byte >> 4
        }
    }

    /// Sets a block, recomputing the affected column's surface height.
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32) -> bool {
        let low = Self::min_y();
        let high = low + (SECTION_COUNT as i32) * 16;
        if !(low..high).contains(&y) {
            return false;
        }
        let section = &mut self.sections[((y - low) / 16) as usize];
        let index = voxel_index(x, y, z);
        let old = section.states.get(index);
        if old == state {
            return false;
        }
        section.states.set(index, state);
        // Keep the non-air count roughly right: the server sends exact
        // counts on chunk load, and this only has to drive meshing.
        let was_air = old == 0;
        let is_air = state == 0;
        if was_air && !is_air {
            section.block_count = section.block_count.saturating_add(1);
        } else if !was_air && is_air {
            section.block_count = section.block_count.saturating_sub(1);
        }
        self.refresh_surface(x, z);
        true
    }

    /// Recomputes one column's highest non-air block.
    pub fn refresh_surface(&mut self, x: i32, z: i32) {
        let column = (x & 15) as usize + (z & 15) as usize * 16;
        let voxel = ((z & 15) as usize) * 16 + (x & 15) as usize;
        let mut highest = i32::MIN;
        'outer: for (si, section) in self.sections.iter().enumerate().rev() {
            if let Some(value) = section.states.uniform_value() {
                if value != 0 {
                    highest = Self::min_y() + si as i32 * 16;
                    break 'outer;
                }
                continue;
            }
            for local_y in (0..16).rev() {
                let index = local_y * 256 + voxel;
                if section.states.get(index) != 0 {
                    highest = Self::min_y() + si as i32 * 16 + local_y as i32;
                    break 'outer;
                }
            }
        }
        self.surface_heights[column] = highest;
    }

    /// Whether the section at world section index `section_index` is
    /// entirely air (used to skip meshing).
    pub fn section_is_empty(&self, section_index: usize) -> bool {
        self.sections.get(section_index).is_some_and(|s| {
            s.block_count == 0 && s.states.is_uniform() && s.states.palette()[0] == 0
        })
    }
}

/// Voxel index inside a section, matching the vanilla storage order.
pub fn voxel_index(x: i32, y: i32, z: i32) -> usize {
    ((y & 15) as usize) * 256 + ((z & 15) as usize) * 16 + (x & 15) as usize
}

/// A parsed chunk packet body: chunk coordinates, the chunk itself, and
/// the leftover bytes (must be empty for a well-formed packet).
pub struct DecodedChunk {
    pub chunk: ClientChunk,
}

/// Decodes the body of `level_chunk_with_light`.
///
/// Layout: `[cx: Int][cz: Int][heightmaps: Prefixed Array][data: Prefixed
/// Byte Array][block entities: Prefixed Array][light]`.
pub fn decode_chunk_packet(body: &[u8], total_states: usize) -> Result<DecodedChunk, String> {
    let mut pos = 0usize;

    let cx = i32::from_be_bytes(read_bytes(body, &mut pos, 4)?.try_into().expect("4 bytes"));
    let cz = i32::from_be_bytes(read_bytes(body, &mut pos, 4)?.try_into().expect("4 bytes"));

    // Heightmaps: skip (the client recomputes its own surfaces from the
    // block data, which is all the mesher needs).
    let hm_count = read_varint(body, &mut pos)?;
    for _ in 0..hm_count.max(0) {
        let _kind = read_varint(body, &mut pos)?;
        let longs = read_varint(body, &mut pos)?.max(0) as usize;
        read_bytes(body, &mut pos, longs.saturating_mul(8))?;
    }

    let data_len = read_varint(body, &mut pos)?.max(0) as usize;
    let data = read_bytes(body, &mut pos, data_len)?;
    let mut chunk = decode_chunk_data(&cx, &cz, data, total_states)?;

    // Block entities: skipped (no visuals depend on them in C1).
    let be_count = read_varint(body, &mut pos)?;
    for _ in 0..be_count.max(0) {
        read_bytes(body, &mut pos, 1)?; // packed xz
        read_bytes(body, &mut pos, 2)?; // y
        let _kind = read_varint(body, &mut pos)?;
        // Network NBT: skip by decoding just enough to find its length.
        let nbt_len = skip_network_nbt(body, pos)?;
        read_bytes(body, &mut pos, nbt_len)?;
    }

    let light = &body[pos..];
    decode_light(light, &mut chunk)?;

    Ok(DecodedChunk { chunk })
}

fn read_bytes<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], String> {
    if *pos + n > data.len() {
        return Err(format!(
            "chunk packet truncated at {pos}: wanted {n}, have {}",
            data.len() - *pos
        ));
    }
    let out = &data[*pos..*pos + n];
    *pos += n;
    Ok(out)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<i32, String> {
    let (value, used) =
        varint::decode_varint(&data[*pos..]).map_err(|e| format!("bad varint: {e:?}"))?;
    *pos += used;
    Ok(value)
}

/// Decodes the chunk data blob into sections.
fn decode_chunk_data(
    cx: &i32,
    cz: &i32,
    data: &[u8],
    total_states: usize,
) -> Result<ClientChunk, String> {
    let mut pos = 0usize;
    let mut sections = Vec::with_capacity(SECTION_COUNT);
    for section_index in 0..SECTION_COUNT {
        if pos + 4 > data.len() {
            return Err(format!("section {section_index}: truncated header"));
        }
        let block_count = i16::from_be_bytes([data[pos], data[pos + 1]]);
        let fluid_count = i16::from_be_bytes([data[pos + 2], data[pos + 3]]);
        pos += 4;
        let states = read_container(data, &mut pos, Kind::Blocks, total_states)?;
        let biomes = read_container(data, &mut pos, Kind::Biomes, 64)?;
        sections.push(ClientSection {
            block_count,
            fluid_count,
            states,
            biomes,
            sky_light: vec![0; LAYER_BYTES],
            block_light: vec![0; LAYER_BYTES],
        });
    }
    if pos != data.len() {
        return Err(format!(
            "chunk data has {} trailing bytes",
            data.len() - pos
        ));
    }
    let mut chunk = ClientChunk {
        x: *cx,
        z: *cz,
        sections,
        surface_heights: [i32::MIN; 256],
        loaded: true,
    };
    for x in 0..16 {
        for z in 0..16 {
            chunk.refresh_surface(x, z);
        }
    }
    Ok(chunk)
}

/// Reads one paletted container (bits byte, palette, packed longs).
fn read_container(
    data: &[u8],
    pos: &mut usize,
    kind: Kind,
    total_registry_size: usize,
) -> Result<PalettedContainer, String> {
    let bits = *data
        .get(*pos)
        .ok_or_else(|| "container: missing bits-per-entry".to_string())?;
    *pos += 1;

    // Vanilla's wire form: 0 bits means single-value (VarInt), up to the
    // kind's linear-palette ceiling means an inline palette, above that
    // the global palette (indices are registry ids).
    if bits == 0 {
        let value = read_varint(data, pos)?;
        return PalettedContainer::from_palette(kind, vec![value], total_registry_size);
    }
    let linear_max_bits = match kind {
        Kind::Blocks => 8,
        Kind::Biomes => 3,
    };
    let palette = if bits <= linear_max_bits {
        let len = read_varint(data, pos)?;
        if len < 0 {
            return Err("container: negative palette length".to_string());
        }
        let len = len as usize;
        if len > kind.max_linear_entries() {
            return Err(format!("container: palette of {len} entries too large"));
        }
        let mut palette = Vec::with_capacity(len);
        for _ in 0..len {
            palette.push(read_varint(data, pos)?);
        }
        palette
    } else {
        (0..total_registry_size.max(1) as i32).collect()
    };

    let per_long = 64 / bits.max(1) as usize;
    let entries = kind.entries();
    let longs = entries.div_ceil(per_long);
    let bytes = longs * 8;
    if *pos + bytes > data.len() {
        return Err("container: truncated packed data".to_string());
    }
    let mut words = Vec::with_capacity(longs);
    for i in 0..longs {
        let start = *pos + i * 8;
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[start..start + 8]);
        words.push(u64::from_be_bytes(b) as i64);
    }
    *pos += bytes;

    let mut container = PalettedContainer::from_palette(kind, palette, total_registry_size)?;
    container
        .unpack_data(bits, &words)
        .map_err(|e| format!("container unpack: {e}"))?;
    Ok(container)
}

/// Applies the 26.3 light payload to the chunk's sections.
///
/// `skyYMask, blockYMask, emptySkyYMask, emptyBlockYMask` (each a BitSet:
/// VarInt byte length + little-endian bits), then the sky and block
/// update arrays. Sections in neither mask keep the engine defaults (sky
/// 15, block 0); empty-mask sections are explicitly zero.
fn decode_light(light: &[u8], chunk: &mut ClientChunk) -> Result<(), String> {
    let mut pos = 0usize;
    let mut masks: Vec<Vec<usize>> = Vec::with_capacity(4);
    for i in 0..4 {
        let len = read_varint(light, &mut pos)?;
        if len < 0 || pos + len as usize > light.len() {
            return Err(format!("light: mask {i} truncated"));
        }
        let raw = &light[pos..pos + len as usize];
        pos += len as usize;
        masks.push(
            (0..raw.len() * 8)
                .filter(|bit| raw[bit / 8] >> (bit % 8) & 1 == 1)
                .collect(),
        );
    }

    // Defaults: sky 15, block 0.
    let mut sky: Vec<Option<Vec<u8>>> = vec![Some(vec![0xFF; LAYER_BYTES]); LIGHT_SECTION_COUNT];
    let mut block: Vec<Option<Vec<u8>>> = vec![Some(vec![0x00; LAYER_BYTES]); LIGHT_SECTION_COUNT];

    for (layer_index, target) in [(0usize, &mut sky), (1usize, &mut block)] {
        let count = read_varint(light, &mut pos)?.max(0) as usize;
        let mut arrays = Vec::with_capacity(count);
        for _ in 0..count {
            let n = read_varint(light, &mut pos)?.max(0) as usize;
            if pos + n > light.len() {
                return Err("light: update array truncated".to_string());
            }
            arrays.push(light[pos..pos + n].to_vec());
            pos += n;
        }
        for (array_index, &section) in masks[layer_index].iter().enumerate() {
            let Some(array) = arrays.get(array_index) else {
                return Err(format!(
                    "light: mask names {} sections but only {} arrays",
                    masks[layer_index].len(),
                    arrays.len()
                ));
            };
            if section < LIGHT_SECTION_COUNT {
                target[section] = Some(pad_layer(array));
            }
        }
        for &section in &masks[layer_index + 2] {
            if section < LIGHT_SECTION_COUNT {
                target[section] = Some(vec![0; LAYER_BYTES]);
            }
        }
    }

    if pos != light.len() {
        return Err(format!("light: {} trailing bytes", light.len() - pos));
    }

    // Copy the light sections overlapping the world into the chunk.
    for (section_index, section) in chunk.sections.iter_mut().enumerate() {
        let light_index = (section_index as i32 + (MIN_SECTION - MIN_LIGHT_SECTION)) as usize;
        if let Some(Some(layer)) = sky.get(light_index) {
            section.sky_light = pad_layer(layer);
        }
        if let Some(Some(layer)) = block.get(light_index) {
            section.block_light = pad_layer(layer);
        }
    }
    Ok(())
}

/// Pads or trims a light array to exactly one section of nibbles.
fn pad_layer(bytes: &[u8]) -> Vec<u8> {
    if bytes.len() == LAYER_BYTES {
        return bytes.to_vec();
    }
    let mut out = vec![0u8; LAYER_BYTES];
    let n = bytes.len().min(LAYER_BYTES);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

/// Returns the byte length of the network-NBT value starting at `pos`.
///
/// Network NBT is a nameless tag stream; walking it needs the same
/// grammar as `mc-nbt`, but we only need the length, so this mirrors the
/// reader's traversal without building values.
fn skip_network_nbt(data: &[u8], start: usize) -> Result<usize, String> {
    let mut pos = start;
    skip_tag_payload(data, &mut pos, 0)?;
    Ok(pos - start)
}

/// Skips a full named tag: the type byte followed by its payload.
fn skip_tag_payload(data: &[u8], pos: &mut usize, depth: u32) -> Result<(), String> {
    let tag = *data
        .get(*pos)
        .ok_or_else(|| "nbt: truncated tag".to_string())?;
    *pos += 1;
    skip_payload_of(data, pos, tag, depth)
}

/// One item on the skipper's explicit work stack.
enum SkipItem {
    /// A payload whose type byte has already been consumed.
    Payload(u8, u32),
    /// A compound whose remaining entries still need skipping.
    Compound(u32),
    /// A list with `remaining` elements of `elem` left to skip.
    ListRepeat {
        elem: u8,
        remaining: i32,
        depth: u32,
    },
}

/// Skips the payload of a tag whose type byte has already been consumed.
///
/// List elements and compound children are payloads only, so this must not
/// read another type byte. The traversal is iterative (explicit heap stack),
/// so hostile, deeply nested data fails cleanly at the depth limit instead of
/// overflowing the thread stack.
fn skip_payload_of(data: &[u8], pos: &mut usize, tag: u8, depth: u32) -> Result<(), String> {
    let mut stack = vec![SkipItem::Payload(tag, depth)];
    while let Some(item) = stack.pop() {
        match item {
            SkipItem::ListRepeat {
                elem,
                mut remaining,
                depth,
            } => {
                if remaining <= 0 {
                    continue;
                }
                remaining -= 1;
                stack.push(SkipItem::ListRepeat {
                    elem,
                    remaining,
                    depth,
                });
                stack.push(SkipItem::Payload(elem, depth));
            }
            SkipItem::Compound(depth) => {
                let child = *data
                    .get(*pos)
                    .ok_or_else(|| "nbt: truncated compound".to_string())?;
                if child == 0 {
                    *pos += 1;
                    continue;
                }
                *pos += 1;
                let name_len = read_u16(data, pos)? as usize;
                advance(data, pos, name_len)?;
                stack.push(SkipItem::Compound(depth));
                stack.push(SkipItem::Payload(child, depth + 1));
            }
            SkipItem::Payload(tag, depth) => {
                if depth > 512 {
                    return Err("nbt: too deeply nested".to_string());
                }
                match tag {
                    0 => {}
                    1 => advance(data, pos, 1)?,
                    2 => advance(data, pos, 2)?,
                    3 => advance(data, pos, 4)?,
                    4 => advance(data, pos, 8)?,
                    5 => advance(data, pos, 4)?,
                    6 => advance(data, pos, 8)?,
                    7 => {
                        let len = read_i32(data, pos)?.max(0) as usize;
                        advance(data, pos, len)?;
                    }
                    8 => {
                        let len = read_u16(data, pos)? as usize;
                        advance(data, pos, len)?;
                    }
                    9 => {
                        let element = *data
                            .get(*pos)
                            .ok_or_else(|| "nbt: truncated list".to_string())?;
                        *pos += 1;
                        let count = read_i32(data, pos)?.max(0) as usize;
                        if element == 0 || count == 0 {
                            continue;
                        }
                        stack.push(SkipItem::ListRepeat {
                            elem: element,
                            remaining: count as i32,
                            depth: depth + 1,
                        });
                    }
                    10 => {
                        stack.push(SkipItem::Compound(depth));
                    }
                    11 => {
                        let len = read_i32(data, pos)?.max(0) as usize;
                        advance(data, pos, len.saturating_mul(4))?;
                    }
                    12 => {
                        let len = read_i32(data, pos)?.max(0) as usize;
                        advance(data, pos, len.saturating_mul(8))?;
                    }
                    other => return Err(format!("nbt: unknown tag {other}")),
                }
            }
        }
    }
    Ok(())
}

fn advance(data: &[u8], pos: &mut usize, n: usize) -> Result<(), String> {
    if *pos + n > data.len() {
        return Err("nbt: truncated payload".to_string());
    }
    *pos += n;
    Ok(())
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16, String> {
    if *pos + 2 > data.len() {
        return Err("nbt: truncated u16".to_string());
    }
    let value = u16::from_be_bytes([data[*pos], data[*pos + 1]]);
    *pos += 2;
    Ok(value)
}

fn read_i32(data: &[u8], pos: &mut usize) -> Result<i32, String> {
    if *pos + 4 > data.len() {
        return Err("nbt: truncated i32".to_string());
    }
    let value = i32::from_be_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
    *pos += 4;
    Ok(value)
}

/// Converts a client chunk into the shared `mc-world` chunk type, so the
/// two representations can be compared in tests.
pub fn to_world_chunk(chunk: &ClientChunk) -> Chunk {
    let mut out = Chunk::empty(chunk.x, chunk.z, 0, 0, 64);
    for (index, section) in chunk.sections.iter().enumerate() {
        out.sections[index].block_count = section.block_count;
        out.sections[index].states = section.states.clone();
        out.sections[index].biomes = section.biomes.clone();
        out.sections[index].sky_light = Some(section.sky_light.clone());
        out.sections[index].block_light = Some(section.block_light.clone());
    }
    out.surface_heights = chunk.surface_heights;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Flat-world state ids (ground truth from the data-generator reports):
    // air 0, bedrock 88, dirt 10, grass_block 9, plains biome 41.
    const AIR: i32 = 0;
    const BEDROCK: i32 = 88;
    const DIRT: i32 = 10;
    const GRASS: i32 = 9;
    const PLAINS: i32 = 41;
    const VOID_BIOME: i32 = 59;

    fn flat_chunk() -> Chunk {
        let mut chunk = Chunk::empty(0, 0, AIR, PLAINS, 64);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, -64, z, BEDROCK, AIR);
                chunk.set_block(x, -63, z, DIRT, AIR);
                chunk.set_block(x, -62, z, DIRT, AIR);
                chunk.set_block(x, -61, z, GRASS, AIR);
            }
        }
        chunk.recompute_all_surfaces();
        chunk
    }

    /// Builds a full chunk packet body from a server-side chunk.
    fn packet_body(chunk: &Chunk, total_states: usize) -> Vec<u8> {
        mc_world::tracking::assemble_chunk_packet(chunk, total_states, &[]).body
    }

    #[test]
    fn decodes_a_generated_flat_chunk() {
        let chunk = flat_chunk();
        let body = packet_body(&chunk, 26_000);
        let decoded = decode_chunk_packet(&body, 26_000).expect("decode");
        let client = decoded.chunk;
        assert_eq!((client.x, client.z), (0, 0));
        assert!(client.loaded);
        // Bottom section: bedrock/dirt/grass layers.
        assert_eq!(client.block(0, -64, 0), BEDROCK);
        assert_eq!(client.block(0, -61, 0), GRASS);
        assert_eq!(client.block(15, -60, 15), AIR);
        // Surface heights: -61 in every column.
        assert_eq!(client.surface_heights[0], -61);
        assert_eq!(client.surface_heights[255], -61);
        // Sky light above the surface, dark inside the ground.
        assert_eq!(client.sky_light(0, -60, 0), 15);
        assert_eq!(client.sky_light(0, -64, 0), 0);
        assert_eq!(client.block_light(0, -60, 0), 0);
    }

    #[test]
    fn decoded_chunk_matches_source_blocks() {
        let chunk = flat_chunk();
        let body = packet_body(&chunk, 26_000);
        let client = decode_chunk_packet(&body, 26_000).expect("decode").chunk;
        for x in [0, 7, 15] {
            for z in [0, 3, 15] {
                for y in -64..-55 {
                    assert_eq!(
                        client.block(x, y, z),
                        chunk.get_block(x, y, z),
                        "block ({x},{y},{z})"
                    );
                }
            }
        }
    }

    #[test]
    fn an_empty_packet_body_is_rejected() {
        assert!(decode_chunk_packet(&[], 26_000).is_err());
        // Just coordinates and nothing else.
        let mut body = Vec::new();
        body.extend_from_slice(&0i32.to_be_bytes());
        body.extend_from_slice(&0i32.to_be_bytes());
        assert!(decode_chunk_packet(&body, 26_000).is_err());
    }

    #[test]
    fn all_air_chunk_round_trips() {
        let chunk = Chunk::empty(3, -5, AIR, VOID_BIOME, 64);
        let body = packet_body(&chunk, 26_000);
        let client = decode_chunk_packet(&body, 26_000).expect("decode").chunk;
        assert_eq!((client.x, client.z), (3, -5));
        for y in [-64, 0, 100, 319] {
            assert_eq!(client.block(0, y, 0), AIR);
        }
        assert_eq!(client.surface_heights[0], i32::MIN);
        // A fully lit sky column.
        assert_eq!(client.sky_light(0, 0, 0), 15);
    }

    #[test]
    fn set_block_updates_surface_height() {
        let chunk = flat_chunk();
        let body = packet_body(&chunk, 26_000);
        let mut client = decode_chunk_packet(&body, 26_000).expect("decode").chunk;
        assert_eq!(client.block(4, -61, 5), GRASS);
        assert!(client.set_block(4, -61, 5, AIR));
        assert_eq!(client.block(4, -61, 5), AIR);
        assert_eq!(client.surface_heights[4 + 5 * 16], -62);
        assert!(client.set_block(4, 0, 5, 1));
        assert_eq!(client.surface_heights[4 + 5 * 16], 0);
        // Setting the same state again reports no change.
        assert!(!client.set_block(4, 0, 5, 1));
    }

    #[test]
    fn empty_chunk_is_all_air_and_lit() {
        let chunk = ClientChunk::empty(9, 9);
        assert!(!chunk.loaded);
        assert_eq!(chunk.block(0, 0, 0), 0);
        assert_eq!(chunk.sky_light(0, 0, 0), 15);
        assert_eq!(chunk.sky_light(0, 319, 0), 15);
        assert_eq!(chunk.sky_light(0, -64, 0), 15);
        assert_eq!(chunk.block_light(0, 0, 0), 0);
    }

    #[test]
    fn network_nbt_skipping_walks_a_compound() {
        // { name: "x", list: [1i, 2i] } as network NBT.
        let mut bytes = Vec::new();
        bytes.push(10u8); // compound
        bytes.push(8); // TAG_String
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.push(b'n');
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.push(b'v');
        bytes.push(9); // TAG_List
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.push(b'l');
        bytes.push(3); // list of ints
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.extend_from_slice(&1i32.to_be_bytes());
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.push(0); // end
        let len = skip_network_nbt(&bytes, 0).unwrap();
        assert_eq!(len, bytes.len());
        // Truncated input is rejected rather than panicking.
        assert!(skip_network_nbt(&bytes[..bytes.len() - 2], 0).is_err());
    }
}
