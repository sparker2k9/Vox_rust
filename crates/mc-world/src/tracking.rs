//! Per-player chunk tracking and network chunk packet assembly.

use crate::chunk::Chunk;
use crate::network;
use mc_core::varint;
use mc_data::DataRegistry;

/// The assembled pieces of a `level_chunk_with_light` packet body.
pub struct ChunkPacket {
    pub body: Vec<u8>,
}

/// Assembles the chunk packet: [cx Int][cz Int][heightmaps: 0 entries]
/// [Data: varint len + bytes][Block Entities: 0][Light: template bytes].
///
/// The heightmaps are intentionally empty: the 26.3 client computes them
/// from the chunk data (capture-verified — the vanilla server sends an
/// empty array too). The light bytes are the per-chunk captured template;
/// see docs/m3-chunk-format.md.
pub fn assemble_chunk_packet(
    chunk: &Chunk,
    light_template: Option<&[u8]>,
    total_states: usize,
    fluid_ids: &[i32],
) -> ChunkPacket {
    let data = network::encode_chunk_data(chunk, total_states, fluid_ids);
    let light_len = light_template.map_or(0, |l| l.len());
    let mut body = Vec::with_capacity(data.len() + light_len + 16);
    body.extend_from_slice(&chunk.x.to_be_bytes());
    body.extend_from_slice(&chunk.z.to_be_bytes());
    varint::write_varint(&mut body, 0); // heightmaps: empty array
    varint::write_varint(&mut body, data.len() as i32);
    body.extend_from_slice(&data);
    varint::write_varint(&mut body, 0); // block entities: empty
    match light_template {
        Some(light) => body.extend_from_slice(light),
        // No captured template: trust edges 0, all masks empty, no
        // arrays — the client then applies its default lighting.
        None => body.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0]),
    }
    ChunkPacket { body }
}

/// Tracks which chunks a player has been sent, relative to their center.
#[derive(Clone, Debug)]
pub struct PlayerChunks {
    pub center: (i32, i32),
    pub view_distance: i32,
    pub sent: std::collections::HashSet<(i32, i32)>,
}

/// Chunks to send (in range, not yet sent) and to forget (out of range).
pub type ChunkUpdates = (Vec<(i32, i32)>, Vec<(i32, i32)>);

impl PlayerChunks {
    pub fn new(view_distance: i32) -> Self {
        PlayerChunks {
            center: (i32::MAX, i32::MAX),
            view_distance,
            sent: std::collections::HashSet::new(),
        }
    }

    /// Updates the center from a block position; returns the chunks to
    /// send (in range, not yet sent) and to forget (sent, out of range).
    pub fn update_center(&mut self, block_x: i32, block_z: i32) -> ChunkUpdates {
        let new_center = (block_x >> 4, block_z >> 4);
        if new_center == self.center {
            return (Vec::new(), Vec::new());
        }
        self.center = new_center;
        let r = self.view_distance;
        let mut send = Vec::new();
        let mut forget = Vec::new();
        for dx in -(r + 1)..=(r + 1) {
            for dz in -(r + 1)..=(r + 1) {
                let key = (self.center.0 + dx, self.center.1 + dz);
                let in_range = dx.abs() <= r && dz.abs() <= r;
                if in_range && self.sent.insert(key) {
                    send.push(key);
                }
            }
        }
        let keys: Vec<(i32, i32)> = self.sent.iter().copied().collect();
        for key in keys {
            let dx = key.0 - self.center.0;
            let dz = key.1 - self.center.1;
            if dx.abs() > r || dz.abs() > r {
                self.sent.remove(&key);
                forget.push(key);
            }
        }
        (send, forget)
    }
}

/// Registry-driven block interaction helpers.
pub struct Interaction {
    pub registry: std::sync::Arc<DataRegistry>,
}

impl Interaction {
    /// The state id a block item places (its default state).
    pub fn place_state(&self, item: &str) -> Option<i32> {
        if self.registry.is_block_item(item) {
            self.registry.default_state(item)
        } else {
            None
        }
    }
}
