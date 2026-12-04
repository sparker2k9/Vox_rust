//! Chunk meshing: hidden-face culling across chunk borders, one vertex
//! format, and a separate transparent pass.
//!
//! The mesher works on the client's decoded chunk store
//! ([`mc_client_world::ClientWorld`]) so faces on a chunk's outer border
//! can be culled against the neighbouring chunk's blocks. Missing
//! neighbours read as air, which means a chunk meshed before its
//! neighbour arrives emits border faces; meshing it again after the
//! neighbour arrives removes them. Both arrival orders therefore converge
//! on the same mesh, which is what the tests pin down.
//!
//! C1 has no blockstate/model JSON, so every block is a full cube and
//! each face picks its tile through the atlas name rule. Fluids and other
//! non-opaque blocks go into the transparent pass, which the renderer
//! draws after opaque geometry with depth writes disabled.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use mc_client_world::chunk::ClientChunk;
use mc_client_world::ClientWorld;
use mc_data::DataRegistry;
use mc_world::chunk::SECTION_COUNT;

use crate::atlas::{Atlas, FaceKind};

/// One mesher vertex. `light` is a baked 0–1 brightness from sky/block
/// light combined with the face's directional shade.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub light: f32,
}

impl Vertex {
    /// Vertex buffer layout for the chunk pipeline.
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x2,
            2 => Float32,
        ],
    };
}

/// Meshes for one chunk, split into the opaque and transparent passes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    pub opaque: Vec<Vertex>,
    pub opaque_indices: Vec<u32>,
    pub transparent: Vec<Vertex>,
    pub transparent_indices: Vec<u32>,
}

impl MeshData {
    /// Number of quads (two triangles each) across both passes.
    pub fn quad_count(&self) -> usize {
        (self.opaque_indices.len() + self.transparent_indices.len()) / 6
    }

    pub fn is_empty(&self) -> bool {
        self.opaque_indices.is_empty() && self.transparent_indices.is_empty()
    }

    /// A stable hash of every vertex and index, for golden tests and for
    /// comparing meshes built in different orders.
    pub fn checksum(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(bytemuck::cast_slice(&self.opaque));
        mix(bytemuck::cast_slice(&self.opaque_indices));
        mix(bytemuck::cast_slice(&self.transparent));
        mix(bytemuck::cast_slice(&self.transparent_indices));
        hash
    }
}

/// State id → block name/opacity, built once from the data registry.
///
/// C1 uses only the name (for the atlas rule) and a small transparency
/// set; there is no blockstate or model data yet.
#[derive(Clone, Debug, Default)]
pub struct BlockTable {
    names: Vec<Option<String>>,
    transparent: Vec<bool>,
}

impl BlockTable {
    /// Builds a table covering every state in `registry`.
    pub fn from_registry(registry: &DataRegistry) -> BlockTable {
        let count = registry.state_count();
        let mut names = Vec::with_capacity(count);
        for state in 0..count as i32 {
            names.push(registry.state_info(state).map(|(name, _)| name.to_string()));
        }
        let transparent = names
            .iter()
            .map(|name| name.as_deref().is_some_and(is_transparent_block))
            .collect();
        BlockTable { names, transparent }
    }

    /// Builds a table from explicit `(state, name)` pairs. Used by tests
    /// so they do not depend on the full vanilla registry.
    pub fn from_pairs(pairs: &[(i32, &str)]) -> BlockTable {
        let max = pairs.iter().map(|(state, _)| *state).max().unwrap_or(0);
        let mut names = vec![None; (max + 1).max(1) as usize];
        for (state, name) in pairs {
            if *state >= 0 {
                names[*state as usize] = Some((*name).to_string());
            }
        }
        let transparent = names
            .iter()
            .map(|name| name.as_deref().is_some_and(is_transparent_block))
            .collect();
        BlockTable { names, transparent }
    }

    /// Block name for a state, if known.
    pub fn name(&self, state: i32) -> Option<&str> {
        if state < 0 {
            return None;
        }
        self.names.get(state as usize).and_then(Option::as_deref)
    }

    /// Whether the state is air (or unknown, which is treated as air).
    pub fn is_air(&self, state: i32) -> bool {
        state == 0 || self.name(state).is_none_or(|name| name == "minecraft:air")
    }

    /// Whether the state renders in the transparent pass.
    pub fn is_transparent(&self, state: i32) -> bool {
        if state < 0 {
            return false;
        }
        self.transparent
            .get(state as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether the state fully hides the face of a neighbouring block.
    pub fn is_opaque(&self, state: i32) -> bool {
        !self.is_air(state) && !self.is_transparent(state)
    }
}

/// Blocks the C1 mesher draws in the transparent pass.
///
/// This is a hand-written list because blockstate/model data is out of
/// scope for C1; it is documented as a known gap in the milestone report.
fn is_transparent_block(name: &str) -> bool {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(
        bare,
        "water"
            | "lava"
            | "glass"
            | "glass_pane"
            | "ice"
            | "slime_block"
            | "honey_block"
            | "leaves"
            | "oak_leaves"
            | "spruce_leaves"
            | "birch_leaves"
            | "jungle_leaves"
            | "acacia_leaves"
            | "dark_oak_leaves"
            | "mangrove_leaves"
            | "cherry_leaves"
            | "azalea_leaves"
            | "flowering_azalea_leaves"
            | "vine"
            | "cobweb"
            | "ladder"
            | "torch"
            | "wall_torch"
            | "soul_torch"
            | "soul_wall_torch"
            | "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "red_tulip"
            | "orange_tulip"
            | "white_tulip"
            | "pink_tulip"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "sugar_cane"
            | "kelp"
            | "seagrass"
            | "tall_seagrass"
    )
}

/// One cube face: its normal, four corners (counter-clockwise seen from
/// outside), the atlas face kind, and the directional shade.
struct Face {
    normal: [i32; 3],
    /// Corner offsets relative to the block's minimum corner, in
    /// counter-clockwise winding for the outward normal.
    corners: [[f32; 3]; 4],
    kind: FaceKind,
    shade: f32,
}

const FACES: [Face; 6] = [
    Face {
        normal: [0, 1, 0],
        corners: [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ],
        kind: FaceKind::Top,
        shade: 1.0,
    },
    Face {
        normal: [0, -1, 0],
        corners: [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
        ],
        kind: FaceKind::Bottom,
        shade: 0.5,
    },
    Face {
        normal: [0, 0, -1],
        corners: [
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ],
        kind: FaceKind::Side,
        shade: 0.8,
    },
    Face {
        normal: [0, 0, 1],
        corners: [
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ],
        kind: FaceKind::Side,
        shade: 0.8,
    },
    Face {
        normal: [-1, 0, 0],
        corners: [
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
            [0.0, 1.0, 0.0],
        ],
        kind: FaceKind::Side,
        shade: 0.6,
    },
    Face {
        normal: [1, 0, 0],
        corners: [
            [1.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
        ],
        kind: FaceKind::Side,
        shade: 0.6,
    },
];

/// The 3×3 neighbourhood of chunks used while meshing one chunk.
///
/// Holds shared chunk handles, so a snapshot can be moved to a worker
/// thread and meshed while the client keeps mutating its own store.
pub struct Neighbourhood {
    chunks: [[Option<Arc<ClientChunk>>; 3]; 3],
}

impl Neighbourhood {
    /// Snapshots the 3×3 chunk neighbourhood around `(cx, cz)`.
    pub fn snapshot(world: &ClientWorld, cx: i32, cz: i32) -> Self {
        let mut chunks = [[None, None, None], [None, None, None], [None, None, None]];
        for (dz, row) in chunks.iter_mut().enumerate() {
            for (dx, slot) in row.iter_mut().enumerate() {
                *slot = world.get_shared(cx + dx as i32 - 1, cz + dz as i32 - 1);
            }
        }
        Neighbourhood { chunks }
    }

    /// Splits a local coordinate in `-16..32` into (chunk index 0..3,
    /// in-chunk 0..16).
    fn split(value: i32) -> (usize, i32) {
        let shifted = value + 16;
        ((shifted / 16) as usize, shifted % 16)
    }

    fn block(&self, x: i32, y: i32, z: i32) -> i32 {
        let (ci, lx) = Self::split(x);
        let (ck, lz) = Self::split(z);
        match &self.chunks[ck][ci] {
            Some(chunk) => chunk.block(lx, y, lz),
            None => 0,
        }
    }

    /// Combined sky/block light at a cell, as a 0–1 brightness.
    fn light(&self, x: i32, y: i32, z: i32) -> f32 {
        let (ci, lx) = Self::split(x);
        let (ck, lz) = Self::split(z);
        match &self.chunks[ck][ci] {
            Some(chunk) => {
                let sky = chunk.sky_light(lx, y, lz);
                let block = chunk.block_light(lx, y, lz);
                // Sky light dominates outdoors; block light fills caves.
                (f32::from(sky.max(block)) / 15.0).max(0.08)
            }
            None => 1.0,
        }
    }
}

/// Meshes one chunk against its neighbours.
///
/// Missing neighbour chunks read as air, so border faces are emitted until
/// the neighbour arrives; call this again after inserting a neighbour to
/// remove them.
pub fn mesh_chunk(
    atlas: &Atlas,
    table: &BlockTable,
    world: &ClientWorld,
    cx: i32,
    cz: i32,
) -> MeshData {
    if world.get(cx, cz).is_none() {
        return MeshData::default();
    }
    mesh_neighbourhood(atlas, table, &Neighbourhood::snapshot(world, cx, cz))
}

/// Meshes a chunk from an already-snapshotted neighbourhood. This is what
/// worker threads run; it touches no shared state.
pub fn mesh_neighbourhood(atlas: &Atlas, table: &BlockTable, hood: &Neighbourhood) -> MeshData {
    let mut mesh = MeshData::default();
    let Some(chunk) = &hood.chunks[1][1] else {
        return mesh;
    };
    let base_y = ClientChunk::min_y();

    for section_index in 0..SECTION_COUNT {
        if chunk.section_is_empty(section_index) {
            continue;
        }
        let section_y = base_y + section_index as i32 * 16;
        for y in 0..16 {
            let wy = section_y + y;
            for z in 0..16 {
                for x in 0..16 {
                    let state = hood.block(x, wy, z);
                    if table.is_air(state) {
                        continue;
                    }
                    let Some(name) = table.name(state) else {
                        continue;
                    };
                    let transparent = table.is_transparent(state);
                    for face in &FACES {
                        // The bottom face of the lowest section sits on the
                        // world floor and can never be seen.
                        if face.normal[1] == -1 && wy == base_y {
                            continue;
                        }
                        let nx = x + face.normal[0];
                        let ny = wy + face.normal[1];
                        let nz = z + face.normal[2];
                        if table.is_opaque(hood.block(nx, ny, nz)) {
                            continue;
                        }
                        let tile = atlas.resolve(name, face.kind);
                        let light = hood.light(nx, ny, nz) * face.shade;
                        emit_face(
                            &mut mesh,
                            transparent,
                            face,
                            [x as f32, wy as f32, z as f32],
                            tile.uv,
                            light,
                        );
                    }
                }
            }
        }
    }
    mesh
}

fn emit_face(
    mesh: &mut MeshData,
    transparent: bool,
    face: &Face,
    origin: [f32; 3],
    uv: [f32; 4],
    light: f32,
) {
    let (vertices, indices) = if transparent {
        (&mut mesh.transparent, &mut mesh.transparent_indices)
    } else {
        (&mut mesh.opaque, &mut mesh.opaque_indices)
    };
    let base = vertices.len() as u32;
    // Corners run counter-clockwise from the top-left of the tile as seen
    // from outside, which matches the UV order below.
    let uvs = [
        [uv[0], uv[1]],
        [uv[0], uv[3]],
        [uv[2], uv[3]],
        [uv[2], uv[1]],
    ];
    for (corner, uv) in face.corners.iter().zip(uvs) {
        vertices.push(Vertex {
            position: [
                origin[0] + corner[0],
                origin[1] + corner[1],
                origin[2] + corner[2],
            ],
            uv,
            light,
        });
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Meshes every loaded chunk, keyed by chunk coordinates. The renderer
/// uploads these incrementally and keeps the previous mesh until the new
/// one is ready.
pub fn mesh_all(
    atlas: &Atlas,
    table: &BlockTable,
    world: &ClientWorld,
    keys: &[(i32, i32)],
) -> HashMap<(i32, i32), MeshData> {
    keys.iter()
        .map(|&(cx, cz)| ((cx, cz), mesh_chunk(atlas, table, world, cx, cz)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::Atlas;
    use image::RgbaImage;
    use mc_client_world::chunk::ClientChunk;

    const STONE: i32 = 1;
    const GRASS: i32 = 2;
    const WATER: i32 = 3;
    const DIRT: i32 = 4;
    const BEDROCK: i32 = 5;

    fn solid(key: &str, colour: [u8; 4]) -> (String, RgbaImage) {
        let mut image = RgbaImage::new(16, 16);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba(colour);
        }
        (key.to_string(), image)
    }

    fn atlas() -> Atlas {
        Atlas::build(
            vec![
                solid("stone", [128, 128, 128, 255]),
                solid("grass_block_top", [90, 150, 60, 255]),
                solid("grass_block_side", [110, 130, 70, 255]),
                solid("dirt", [134, 96, 67, 255]),
                solid("water", [30, 60, 200, 255]),
            ],
            &[],
        )
    }

    fn table() -> BlockTable {
        BlockTable::from_pairs(&[
            (STONE, "minecraft:stone"),
            (GRASS, "minecraft:grass_block"),
            (WATER, "minecraft:water"),
            (DIRT, "minecraft:dirt"),
            (BEDROCK, "minecraft:bedrock"),
        ])
    }

    fn world_with(chunks: &[ClientChunk]) -> ClientWorld {
        let mut world = ClientWorld::new(26_000, 2);
        for chunk in chunks {
            world.insert(chunk.clone());
        }
        world
    }

    fn chunk_with(cx: i32, cz: i32, blocks: &[(i32, i32, i32, i32)]) -> ClientChunk {
        let mut chunk = ClientChunk::empty(cx, cz);
        for &(x, y, z, state) in blocks {
            chunk.set_block(x, y, z, state);
        }
        chunk
    }

    fn flat_chunk(cx: i32, cz: i32) -> ClientChunk {
        let mut chunk = ClientChunk::empty(cx, cz);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, -64, z, BEDROCK);
                chunk.set_block(x, -63, z, DIRT);
                chunk.set_block(x, -62, z, DIRT);
                chunk.set_block(x, -61, z, GRASS);
            }
        }
        chunk
    }

    #[test]
    fn a_single_block_emits_six_faces() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[chunk_with(0, 0, &[(0, 0, 0, STONE)])]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert_eq!(mesh.quad_count(), 6);
        assert_eq!(mesh.opaque.len(), 24);
        assert_eq!(mesh.opaque_indices.len(), 36);
        assert!(mesh.transparent.is_empty());
    }

    #[test]
    fn adjacent_blocks_cull_the_shared_face() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[chunk_with(0, 0, &[(0, 0, 0, STONE), (1, 0, 0, STONE)])]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        // 12 faces minus the two facing each other.
        assert_eq!(mesh.quad_count(), 10);
    }

    #[test]
    fn a_fully_enclosed_block_emits_nothing() {
        let atlas = atlas();
        let table = table();
        let mut shell = Vec::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if (dx, dy, dz) != (0, 0, 0) {
                        shell.push((4 + dx, 4 + dy, 4 + dz, STONE));
                    }
                }
            }
        }
        let without_centre = mesh_chunk(
            &atlas,
            &table,
            &world_with(&[chunk_with(0, 0, &shell)]),
            0,
            0,
        );

        let mut with_centre = shell.clone();
        with_centre.push((4, 4, 4, STONE));
        let with_centre = mesh_chunk(
            &atlas,
            &table,
            &world_with(&[chunk_with(0, 0, &with_centre)]),
            0,
            0,
        );

        // Adding the centre block only hides the six shell faces that
        // pointed into the hole; it contributes no faces of its own.
        assert_eq!(
            with_centre.quad_count(),
            without_centre.quad_count() - 6,
            "centre block contributes no faces and hides six"
        );
    }

    #[test]
    fn border_faces_cull_when_the_neighbour_arrives_either_order() {
        let atlas = atlas();
        let table = table();
        // A block on the east edge of chunk (0,0) touching the west edge of
        // chunk (1,0).
        let west = [(15, 0, 0, STONE)];
        let east = [(0, 0, 0, STONE)];

        // Order A: chunk (0,0) first, then (1,0).
        let mut world = world_with(&[chunk_with(0, 0, &west)]);
        assert_eq!(
            mesh_chunk(&atlas, &table, &world, 0, 0).quad_count(),
            6,
            "isolated block has six faces"
        );
        world.insert(chunk_with(1, 0, &east));
        let after = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert_eq!(after.quad_count(), 5, "east face is now hidden");
        assert_eq!(
            mesh_chunk(&atlas, &table, &world, 1, 0).quad_count(),
            5,
            "west face is hidden too"
        );

        // Order B: chunk (1,0) first, then (0,0).
        let mut world = world_with(&[chunk_with(1, 0, &east)]);
        assert_eq!(
            mesh_chunk(&atlas, &table, &world, 1, 0).quad_count(),
            6,
            "isolated neighbour has six faces"
        );
        world.insert(chunk_with(0, 0, &west));
        assert_eq!(mesh_chunk(&atlas, &table, &world, 1, 0).quad_count(), 5);
        let other_order = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert_eq!(other_order.quad_count(), 5);

        // Both orders converge on the same mesh for the same chunk.
        assert_eq!(after.checksum(), other_order.checksum());
    }

    #[test]
    fn superflat_chunk_quad_count_matches_hand_computation() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[flat_chunk(0, 0)]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        // Top: 16×16 = 256. Four exposed sides: 4 × 16 × 4 = 256. The
        // bottom sits on the world floor and is skipped.
        assert_eq!(mesh.quad_count(), 256 + 256);
        assert_eq!(mesh.opaque_indices.len(), 512 * 6);
    }

    #[test]
    fn interior_neighbour_culls_superflat_borders() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[flat_chunk(0, 0), flat_chunk(1, 0)]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        // The east side (16 columns × 4 blocks) is now hidden: 256 fewer.
        assert_eq!(mesh.quad_count(), 512 - 64);
    }

    #[test]
    fn transparent_blocks_use_the_second_pass() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[chunk_with(0, 0, &[(0, 0, 0, WATER)])]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert!(mesh.opaque.is_empty());
        assert_eq!(mesh.transparent.len(), 24);
        assert_eq!(mesh.quad_count(), 6);
        // A transparent block still culls its face against opaque stone,
        // and the stone keeps its face (C1 has no water/stone face-merge
        // rules, documented in the milestone report).
        let world = world_with(&[chunk_with(0, 0, &[(0, 0, 0, WATER), (1, 0, 0, STONE)])]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert_eq!(mesh.transparent.len(), 20, "water's east face is hidden");
        assert_eq!(mesh.opaque.len(), 24, "stone keeps every face");
    }

    #[test]
    fn face_kinds_use_top_side_and_bottom_tiles() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[chunk_with(0, 0, &[(0, 0, 0, GRASS)])]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        let top = atlas.tile("grass_block_top").unwrap().uv;
        let side = atlas.tile("grass_block_side").unwrap().uv;
        let bottom = atlas.tile("dirt").unwrap().uv;
        // The top face's vertices are the four with y = 1.
        let mut seen_top = false;
        let mut seen_side = false;
        let mut seen_bottom = false;
        for vertex in &mesh.opaque {
            let uv = [vertex.uv[0], vertex.uv[1]];
            if vertex.position[1] == 1.0 {
                seen_top |= uv == [top[0], top[1]];
            }
            if vertex.position[1] == 0.0 {
                seen_bottom |= uv == [bottom[0], bottom[1]] || uv == [bottom[2], bottom[3]];
            }
            if (0.0..1.0).contains(&vertex.position[1]) {
                seen_side |= uv == [side[0], side[1]] || uv == [side[2], side[3]];
            }
        }
        assert!(seen_top, "top face samples the top tile");
        assert!(seen_side, "side faces sample the side tile");
        assert!(seen_bottom, "bottom face samples the dirt tile");
    }

    #[test]
    fn light_and_shade_are_baked_into_vertices() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[chunk_with(0, 0, &[(0, 0, 0, STONE)])]);
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        // The top face is brightest, the bottom darkest.
        let top = mesh
            .opaque
            .iter()
            .find(|v| v.position[1] == 1.0)
            .unwrap()
            .light;
        let bottom = mesh
            .opaque
            .iter()
            .find(|v| v.position[1] == 0.0 && v.position[0] == 0.0 && v.position[2] == 0.0)
            .unwrap()
            .light;
        assert!(
            top > bottom,
            "top {top} should be brighter than bottom {bottom}"
        );
        // Sky light in the empty chunk is 15 everywhere, so the top face
        // is unshaded.
        assert!((top - 1.0).abs() < 1e-6);
    }

    #[test]
    fn meshing_is_deterministic() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[flat_chunk(0, 0), flat_chunk(0, 1)]);
        let first = mesh_chunk(&atlas, &table, &world, 0, 0);
        let second = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert_eq!(first, second);
        assert_eq!(first.checksum(), second.checksum());
    }

    #[test]
    fn mesh_all_covers_every_requested_chunk() {
        let atlas = atlas();
        let table = table();
        let world = world_with(&[flat_chunk(0, 0), flat_chunk(1, 0)]);
        let meshes = mesh_all(&atlas, &table, &world, &[(0, 0), (1, 0), (5, 5)]);
        assert_eq!(meshes.len(), 3);
        assert!(meshes[&(5, 5)].is_empty(), "unloaded chunk meshes empty");
    }

    #[test]
    fn a_chunk_loaded_after_meshing_produces_a_clean_mesh() {
        let atlas = atlas();
        let table = table();
        let mut world = world_with(&[]);
        let missing = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert!(missing.is_empty());
        world.insert(flat_chunk(0, 0));
        let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
        assert_eq!(mesh.quad_count(), 512);
    }
}
