//! The in-memory chunk: 24 sections over the overworld height
//! (y = −64…319), heightmaps, and world-coordinate block access.

use crate::paletted::{Kind, PalettedContainer};

/// World bottom (y = −64) as a section index.
pub const MIN_SECTION: i32 = -4;
/// Number of sections across the overworld height (384 / 16).
pub const SECTION_COUNT: usize = 24;
/// Sections per chunk axis.
pub const CHUNK_AXIS: usize = 16;
/// World height in blocks.
pub const WORLD_HEIGHT: i32 = (SECTION_COUNT as i32) * 16;

/// The four heightmaps sent to clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeightmapKind {
    WorldSurface,
    MotionBlocking,
    MotionBlockingNoLeaves,
    OceanFloor,
}

impl HeightmapKind {
    /// The NBT key used in both the network packet and region files.
    pub fn key(self) -> &'static str {
        match self {
            HeightmapKind::WorldSurface => "WORLD_SURFACE",
            HeightmapKind::MotionBlocking => "MOTION_BLOCKING",
            HeightmapKind::MotionBlockingNoLeaves => "MOTION_BLOCKING_NO_LEAVES",
            HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        }
    }

    pub const ALL: [HeightmapKind; 4] = [
        HeightmapKind::WorldSurface,
        HeightmapKind::MotionBlocking,
        HeightmapKind::MotionBlockingNoLeaves,
        HeightmapKind::OceanFloor,
    ];
}

/// One 16×16×16 section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Non-air block count (vanilla ticks sections by this).
    pub block_count: i16,
    pub states: PalettedContainer,
    pub biomes: PalettedContainer,
    /// Sky light per voxel, 0–15 (2048 nibble-packed bytes), if present.
    pub sky_light: Option<Vec<u8>>,
    /// Block light per voxel, 0–15 (2048 nibble-packed bytes), if present.
    pub block_light: Option<Vec<u8>>,
    /// The section's Y index (world y = section_y * 16).
    pub y: i8,
}

impl Section {
    pub fn new(y: i8, air: i32, biome: i32, biome_registry_size: usize) -> Self {
        Section {
            block_count: 0,
            states: PalettedContainer::filled(Kind::Blocks, air, 0),
            biomes: PalettedContainer::filled(Kind::Biomes, biome, biome_registry_size),
            sky_light: None,
            block_light: None,
            y,
        }
    }

    /// Counts entries whose registry id satisfies `predicate`.
    pub fn count_where(&self, predicate: impl Fn(i32) -> bool) -> i16 {
        let mut count = 0i16;
        for &slot in self.states.indices() {
            if predicate(self.states.palette()[slot as usize]) {
                count += 1;
            }
        }
        count
    }
}

/// A chunk in the world.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub x: i32,
    pub z: i32,
    pub sections: Vec<Section>,
    /// Highest non-air block y per column (x + z*16); `i32::MIN` when the
    /// column has no blocks.
    pub surface_heights: [i32; 256],
}

impl Chunk {
    /// Creates an empty chunk filled with `air`.
    pub fn empty(x: i32, z: i32, air: i32, biome: i32, biome_registry_size: usize) -> Self {
        Chunk {
            x,
            z,
            sections: (MIN_SECTION..MIN_SECTION + SECTION_COUNT as i32)
                .map(|y| Section::new(y as i8, air, biome, biome_registry_size))
                .collect(),
            surface_heights: [i32::MIN; 256],
        }
    }

    /// World y of the chunk's bottom row of blocks.
    pub fn min_y(&self) -> i32 {
        MIN_SECTION * 16
    }

    /// Block state id at world coordinates.
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> i32 {
        if !(self.min_y()..self.min_y() + WORLD_HEIGHT).contains(&y) {
            return i32::MIN;
        }
        let index = Self::voxel_index(x, y, z);
        self.sections[((y - self.min_y()) / 16) as usize]
            .states
            .get(index)
    }

    /// Sets a block, maintaining section counts and column heights.
    /// Returns whether anything changed.
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32, air: i32) -> bool {
        if !(self.min_y()..self.min_y() + WORLD_HEIGHT).contains(&y) {
            return false;
        }
        let section_index = ((y - self.min_y()) / 16) as usize;
        let index = Self::voxel_index(x, y, z);
        {
            let section = &mut self.sections[section_index];
            let old = section.states.get(index);
            if old == state {
                return false;
            }
            if old == air && state != air {
                section.block_count += 1;
            } else if old != air && state == air {
                section.block_count -= 1;
            }
            section.states.set(index, state);
        }
        self.refresh_surface(x, z);
        true
    }

    /// Highest non-air block y in a column (`i32::MIN` when empty).
    pub fn surface_y(&self, x: i32, z: i32) -> i32 {
        self.surface_heights[(x & 15) as usize + (z & 15) as usize * 16]
    }

    /// Recomputes every column's surface height.
    pub fn recompute_all_surfaces(&mut self) {
        for x in 0..16i32 {
            for z in 0..16i32 {
                self.refresh_surface(x, z);
            }
        }
    }

    /// Recomputes one column's highest non-air block by scanning top-down.
    pub fn refresh_surface(&mut self, x: i32, z: i32) {
        let column = (x & 15) as usize + (z & 15) as usize * 16;
        let voxel = ((z & 15) as usize) * 16 + (x & 15) as usize;
        let mut highest = i32::MIN;
        'outer: for (si, section) in self.sections.iter().enumerate().rev() {
            if section.states.is_uniform() {
                continue; // single-value sections cannot contain non-air
                          // unless the single value is non-air
            }
            let uniform_non_air = section.states.uniform_value().is_some_and(|v| v != 0);
            if uniform_non_air {
                highest = self.min_y() + si as i32 * 16;
                break 'outer;
            }
            for local_y in (0..16).rev() {
                let slot = section.states.indices()[local_y * 256 + voxel];
                if section.states.palette()[slot as usize] != 0 {
                    highest = self.min_y() + si as i32 * 16 + local_y as i32;
                    break 'outer;
                }
            }
        }
        self.surface_heights[column] = highest;
    }

    /// Voxel index inside a section: y-major, then z, then x.
    pub fn voxel_index(x: i32, y: i32, z: i32) -> usize {
        ((y & 15) as usize) * 256 + ((z & 15) as usize) * 16 + (x & 15) as usize
    }
}
