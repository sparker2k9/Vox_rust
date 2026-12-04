//! The client's loaded chunk set and cross-chunk block access.
//!
//! Kept deliberately small: a map of chunks the server has sent, the
//! server's view distance, and helpers that answer world-coordinate
//! block/light queries — including chunk-border neighbours, which the
//! mesher needs for hidden-face culling.

use std::collections::HashMap;
use std::sync::Arc;

use crate::chunk::{decode_chunk_packet, ClientChunk};
use crate::update::{decode_block_update, decode_section_blocks, BlockEdit};

/// The client-side chunk store.
///
/// Chunks are held behind `Arc` so mesh worker threads can take cheap
/// snapshots of a chunk and its neighbours without copying the section
/// data.
pub struct ClientWorld {
    chunks: HashMap<(i32, i32), Arc<ClientChunk>>,
    /// Server view distance in chunks (from the play Login packet).
    pub view_distance: i32,
    /// The chunk the server last centred us on.
    pub center: (i32, i32),
    /// Total registry size used for global-palette decoding.
    pub total_states: usize,
}

impl ClientWorld {
    pub fn new(total_states: usize, view_distance: i32) -> ClientWorld {
        ClientWorld {
            chunks: HashMap::new(),
            view_distance,
            center: (0, 0),
            total_states,
        }
    }

    /// Number of chunks currently held.
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// The keys of every loaded chunk (sorted for determinism).
    pub fn keys(&self) -> Vec<(i32, i32)> {
        let mut keys: Vec<(i32, i32)> = self.chunks.keys().copied().collect();
        keys.sort();
        keys
    }

    /// Inserts a chunk decoded from a `level_chunk_with_light` body.
    pub fn insert_packet(&mut self, body: &[u8]) -> Result<(i32, i32), String> {
        let decoded = decode_chunk_packet(body, self.total_states)?;
        let key = (decoded.chunk.x, decoded.chunk.z);
        self.chunks.insert(key, Arc::new(decoded.chunk));
        Ok(key)
    }

    /// Inserts a pre-decoded chunk (used by tests).
    pub fn insert(&mut self, chunk: ClientChunk) -> Option<Arc<ClientChunk>> {
        self.chunks.insert((chunk.x, chunk.z), Arc::new(chunk))
    }

    /// Inserts an already shared chunk, keeping the `Arc` so a mesh worker
    /// can hold the same allocation.
    pub fn insert_shared(&mut self, chunk: Arc<ClientChunk>) -> Option<Arc<ClientChunk>> {
        self.chunks.insert((chunk.x, chunk.z), chunk)
    }

    /// Drops a chunk; returns whether it was present.
    pub fn unload(&mut self, x: i32, z: i32) -> bool {
        self.chunks.remove(&(x, z)).is_some()
    }

    pub fn get(&self, x: i32, z: i32) -> Option<&ClientChunk> {
        self.chunks.get(&(x, z)).map(|chunk| chunk.as_ref())
    }

    /// Shared handle to a chunk, for worker threads.
    pub fn get_shared(&self, x: i32, z: i32) -> Option<Arc<ClientChunk>> {
        self.chunks.get(&(x, z)).cloned()
    }

    /// Chunk containing a block coordinate.
    pub fn chunk_at(&self, x: i32, z: i32) -> Option<&ClientChunk> {
        self.get(x >> 4, z >> 4)
    }

    /// Block state at world coordinates; air (0) when the chunk is not
    /// loaded, which makes unknown space look empty rather than solid.
    pub fn block(&self, x: i32, y: i32, z: i32) -> i32 {
        match self.chunk_at(x, z) {
            Some(chunk) => chunk.block(x, y, z),
            None => 0,
        }
    }

    /// Whether the chunk containing a block position is loaded.
    pub fn is_loaded_at(&self, x: i32, z: i32) -> bool {
        self.chunks.contains_key(&(x >> 4, z >> 4))
    }

    /// Applies a single block update, returning the edited chunk key when
    /// the block actually changed.
    pub fn apply_block_update(&mut self, body: &[u8]) -> Result<Option<(i32, i32)>, String> {
        let edit = decode_block_update(body)?;
        Ok(self.apply_edit(edit))
    }

    /// Applies a section blocks update, returning every chunk touched.
    pub fn apply_section_blocks(&mut self, body: &[u8]) -> Result<Vec<(i32, i32)>, String> {
        let edits = decode_section_blocks(body)?;
        let mut touched = Vec::new();
        for edit in edits {
            if let Some(key) = self.apply_edit(edit) {
                if !touched.contains(&key) {
                    touched.push(key);
                }
            }
        }
        Ok(touched)
    }

    fn apply_edit(&mut self, edit: BlockEdit) -> Option<(i32, i32)> {
        let key = (edit.x >> 4, edit.z >> 4);
        let entry = self.chunks.get_mut(&key)?;
        // Mesh workers hold `Arc` snapshots, so an edit while a snapshot is
        // alive must clone the chunk instead of mutating shared data.
        if Arc::get_mut(entry).is_none() {
            let copy = ClientChunk::clone(entry);
            *entry = Arc::new(copy);
        }
        let chunk = Arc::get_mut(entry).expect("entry was made unique above");
        chunk
            .set_block(edit.x, edit.y, edit.z, edit.state)
            .then_some(key)
    }

    /// Sets a block locally (used by the client's own predictions).
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32) -> bool {
        self.apply_edit(BlockEdit { x, y, z, state }).is_some()
    }

    /// Chunks within the square view distance of `center` that are
    /// loaded, sorted.
    pub fn visible_chunks(&self) -> Vec<(i32, i32)> {
        let r = self.view_distance;
        self.keys()
            .into_iter()
            .filter(|&(x, z)| (x - self.center.0).abs() <= r && (z - self.center.1).abs() <= r)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_world::chunk::Chunk;
    use mc_world::tracking::assemble_chunk_packet;

    fn flat_chunk(cx: i32, cz: i32) -> Chunk {
        let mut chunk = Chunk::empty(cx, cz, 0, 41, 64);
        for x in 0..16 {
            for z in 0..16 {
                let wx = cx * 16 + x;
                let wz = cz * 16 + z;
                chunk.set_block(wx, -64, wz, 88, 0);
                chunk.set_block(wx, -63, wz, 10, 0);
                chunk.set_block(wx, -62, wz, 10, 0);
                chunk.set_block(wx, -61, wz, 9, 0);
            }
        }
        chunk.recompute_all_surfaces();
        chunk
    }
    fn packet(cx: i32, cz: i32) -> Vec<u8> {
        assemble_chunk_packet(&flat_chunk(cx, cz), 26_000, &[]).body
    }

    #[test]
    fn chunks_decode_and_answer_world_queries() {
        let mut world = ClientWorld::new(26_000, 2);
        assert_eq!(world.insert_packet(&packet(0, 0)).unwrap(), (0, 0));
        assert_eq!(world.insert_packet(&packet(1, 0)).unwrap(), (1, 0));
        assert_eq!(world.len(), 2);
        // Block in chunk (0,0), then across the border into chunk (1,0).
        assert_eq!(world.block(3, -61, 4), 9);
        assert_eq!(world.block(16, -61, 4), 9);
        assert_eq!(world.block(31, -64, 15), 88);
        // Unloaded space reads as air.
        assert_eq!(world.block(32, -61, 4), 0);
        assert!(!world.is_loaded_at(32, 4));
    }

    #[test]
    fn unload_removes_chunks() {
        let mut world = ClientWorld::new(26_000, 1);
        world.insert_packet(&packet(0, 0)).unwrap();
        assert!(world.unload(0, 0));
        assert!(!world.unload(0, 0));
        assert_eq!(world.block(0, -61, 0), 0);
    }

    #[test]
    fn block_updates_apply_to_the_right_chunk() {
        use crate::update::pack_block_pos;
        let mut world = ClientWorld::new(26_000, 1);
        world.insert_packet(&packet(0, 0)).unwrap();
        world.insert_packet(&packet(1, 0)).unwrap();

        let mut body = Vec::new();
        body.extend_from_slice(&pack_block_pos(17, -61, 2).to_be_bytes());
        mc_core::varint::write_varint(&mut body, 0);
        let touched = world.apply_block_update(&body).unwrap();
        assert_eq!(touched, Some((1, 0)));
        assert_eq!(world.block(17, -61, 2), 0);
        // The neighbour chunk's block is untouched.
        assert_eq!(world.block(15, -61, 2), 9);
    }

    #[test]
    fn section_blocks_update_touches_only_edited_chunks() {
        let mut world = ClientWorld::new(26_000, 1);
        world.insert_packet(&packet(0, 0)).unwrap();
        world.insert_packet(&packet(1, 0)).unwrap();

        // Section (0, -4, 0): two edits inside chunk (0,0).
        let section = -4i64 & 0xFFF;
        let mut body = Vec::new();
        body.extend_from_slice(&section.to_be_bytes());
        mc_core::varint::write_varint(&mut body, 2);
        let local = ((2 << 8) | 3 | (4 << 4)) as i64; // x=2,y=3,z=4 -> world y=-61
        mc_core::varint::write_varlong(&mut body, local);
        let local2 = ((5 << 8) | 1 | (6 << 4)) as i64; // world y=-63
        mc_core::varint::write_varlong(&mut body, local2);

        let touched = world.apply_section_blocks(&body).unwrap();
        assert_eq!(touched, vec![(0, 0)]);
        assert_eq!(world.block(2, -61, 4), 0);
        assert_eq!(world.block(5, -63, 6), 0);
    }

    #[test]
    fn visible_chunks_respects_radius() {
        let mut world = ClientWorld::new(26_000, 1);
        for x in -2..=2 {
            for z in -2..=2 {
                world.insert_packet(&packet(x, z)).unwrap();
            }
        }
        world.center = (0, 0);
        let visible = world.visible_chunks();
        assert_eq!(visible.len(), 9);
        assert!(visible.contains(&(0, 0)));
        assert!(visible.contains(&(-1, 1)));
        assert!(!visible.contains(&(2, 0)));
    }
}
