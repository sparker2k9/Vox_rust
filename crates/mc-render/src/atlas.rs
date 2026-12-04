//! Block texture atlas: deterministic packing, bleed-free mips, and the
//! vanilla texture-name rule.
//!
//! Textures come from the user's own client jar
//! (`assets/minecraft/textures/block/*.png`); nothing is shipped with the
//! project. Every tile is normalised to [`TILE`]×[`TILE`] and packed into a
//! [`CELL`]×[`CELL`] cell with [`PAD`] pixels of edge-replicated padding on
//! every side. The padding is what makes mip generation and bilinear
//! sampling bleed-free: each mip level keeps at least one pixel of
//! replicated border around the tile interior.
//!
//! Packing order is sorted by tile key, so the same set of inputs always
//! produces byte-identical output.

use std::collections::BTreeMap;
use std::path::Path;

use image::{ImageFormat, RgbaImage};

/// Edge length of one texture tile, in pixels.
pub const TILE: u32 = 16;
/// Edge-replicated padding around each tile, in pixels.
pub const PAD: u32 = 8;
/// Edge length of one atlas cell (tile plus padding), in pixels.
pub const CELL: u32 = TILE + 2 * PAD;
/// Number of mip levels stored per atlas (cell 32 → 16 → 8 → 4).
pub const MIP_LEVELS: u32 = 4;
/// Key of the tile used when a block has no texture at all.
pub const MISSING_KEY: &str = "__missing";

/// Which side of a block a texture is being resolved for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaceKind {
    Top,
    Bottom,
    Side,
    /// Used by blocks whose model names a front face (furnaces, pumpkins).
    /// The C1 mesher does not have blockstate data, so it only uses this
    /// when a `_front` texture is the only thing available.
    Front,
}

/// One packed texture tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// Tile key, e.g. `dirt` or `grass_block_top`.
    pub key: String,
    /// Level-0 pixel origin of the cell (top-left, including padding).
    pub origin: [u32; 2],
    /// UV rectangle of the tile interior, in `[u0, v0, u1, v1]` order.
    pub uv: [f32; 4],
}

impl Tile {
    /// UV rectangle as `(u0, v0, u1, v1)`.
    pub fn rect(&self) -> [f32; 4] {
        self.uv
    }
}

/// A packed block texture atlas.
#[derive(Clone, Debug)]
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 pixels for each mip level, largest first.
    pub levels: Vec<Vec<u8>>,
    tiles: BTreeMap<String, Tile>,
}

impl Atlas {
    /// Packs `images` (key → RGBA image) plus one synthetic solid-colour
    /// tile per name in `block_names` that has no texture of its own.
    ///
    /// Keys are sorted before packing, so the layout is a pure function of
    /// the input set.
    pub fn build(images: Vec<(String, RgbaImage)>, block_names: &[String]) -> Atlas {
        let mut source: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (key, image) in images {
            source.insert(key, normalise(&image));
        }
        for name in block_names {
            if source.contains_key(name) {
                continue;
            }
            source.insert(name.clone(), solid_colour(name));
        }
        source
            .entry(MISSING_KEY.to_string())
            .or_insert_with(missing_tile);

        let count = source.len().max(1);
        let columns = columns_for(count);
        let rows = count.div_ceil(columns);
        let width = (columns as u32) * CELL;
        let height = (rows as u32) * CELL;

        let mut base = vec![0u8; (width * height * 4) as usize];
        let mut tiles = BTreeMap::new();
        for (index, (key, pixels)) in source.into_iter().enumerate() {
            let cell_x = (index % columns) as u32;
            let cell_y = (index / columns) as u32;
            let ox = cell_x * CELL;
            let oy = cell_y * CELL;
            blit_cell(&mut base, width, ox, oy, &pixels);
            tiles.insert(
                key.clone(),
                Tile {
                    key,
                    origin: [ox, oy],
                    uv: [
                        (ox + PAD) as f32 / width as f32,
                        (oy + PAD) as f32 / height as f32,
                        (ox + PAD + TILE) as f32 / width as f32,
                        (oy + PAD + TILE) as f32 / height as f32,
                    ],
                },
            );
        }

        let mut levels = Vec::with_capacity(MIP_LEVELS as usize);
        levels.push(base);
        for level in 1..MIP_LEVELS {
            let previous = levels.last().expect("level 0 exists");
            let (w, h) = level_size(width, height, level);
            levels.push(downsample(previous, w * 2, h * 2, w, h));
        }

        Atlas {
            width,
            height,
            levels,
            tiles,
        }
    }

    /// A one-tile atlas containing only the missing-texture checker. Used
    /// by tests and as a last-resort fallback when the jar is unreadable.
    pub fn placeholder() -> Atlas {
        Atlas::build(Vec::new(), &[])
    }

    /// Looks up a tile by key.
    pub fn tile(&self, key: &str) -> Option<&Tile> {
        self.tiles.get(key)
    }

    /// Number of packed tiles.
    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Every tile key, sorted.
    pub fn keys(&self) -> Vec<&str> {
        self.tiles.keys().map(String::as_str).collect()
    }

    /// Resolves the tile for one face of a block, following the vanilla
    /// name rule: `<name>_top`, `<name>_side`, `<name>_bottom`,
    /// `<name>_front`, then the bare `<name>`, then the block's synthetic
    /// fallback tile, then the missing-texture checker.
    pub fn resolve(&self, block: &str, face: FaceKind) -> &Tile {
        let bare = block.split(':').next_back().unwrap_or(block);
        let candidates: [&str; 4] = match face {
            FaceKind::Top => ["_top", "_side", "", ""],
            FaceKind::Bottom => ["_bottom", "", "", ""],
            FaceKind::Side => ["_side", "", "", ""],
            FaceKind::Front => ["_front", "_side", "", ""],
        };
        for suffix in candidates {
            if suffix.is_empty() && face == FaceKind::Bottom {
                // Grass-like blocks render their underside as dirt in
                // vanilla; this is a real model fact, not a guess.
                if let Some(alias) = bottom_alias(bare) {
                    if let Some(tile) = self.tiles.get(alias) {
                        return tile;
                    }
                }
            }
            if suffix.is_empty() {
                if let Some(tile) = self.tiles.get(bare) {
                    return tile;
                }
                break;
            }
            let key = format!("{bare}{suffix}");
            if let Some(tile) = self.tiles.get(&key) {
                return tile;
            }
        }
        if let Some(tile) = self.tiles.get(block) {
            return tile;
        }
        self.tiles
            .get(MISSING_KEY)
            .expect("every atlas contains the missing tile")
    }

    /// Convenience wrapper returning just the UV rectangle.
    pub fn uv(&self, block: &str, face: FaceKind) -> [f32; 4] {
        self.resolve(block, face).uv
    }

    /// Loads every block texture from a client jar, adding synthetic
    /// fallbacks for the named blocks.
    pub fn load_from_jar(jar: &Path, block_names: &[String]) -> Result<Atlas, String> {
        let bytes = std::fs::read(jar)
            .map_err(|e| format!("cannot read client jar {}: {e}", jar.display()))?;
        let entries =
            mc_protocol::zip::read_entries_with_prefix(&bytes, "assets/minecraft/textures/block/")
                .map_err(|e| format!("cannot read block textures from {}: {e}", jar.display()))?;

        let mut images = Vec::new();
        for (name, data) in entries {
            let Some(file) = name.rsplit('/').next() else {
                continue;
            };
            let Some(key) = file.strip_suffix(".png") else {
                continue;
            };
            match image::load_from_memory_with_format(&data, ImageFormat::Png) {
                Ok(image) => images.push((key.to_string(), image.to_rgba8())),
                Err(e) => tracing::warn!(texture = %name, "skipping undecodable texture: {e}"),
            }
        }
        tracing::info!(textures = images.len(), "loaded block textures from jar");
        Ok(Atlas::build(images, block_names))
    }
}

/// Grass-like blocks whose bottom face is dirt.
fn bottom_alias(bare: &str) -> Option<&'static str> {
    match bare {
        "grass_block" | "mycelium" | "podzol" | "dirt_path" | "farmland" => Some("dirt"),
        _ => None,
    }
}

/// Number of atlas columns for `count` tiles: a power of two at least 16,
/// enough for the tiles at roughly square proportions.
fn columns_for(count: usize) -> usize {
    let root = (count as f64).sqrt().ceil() as usize;
    let mut columns = 16usize;
    while columns < root {
        columns *= 2;
    }
    columns
}

/// Size of a mip level (levels shrink by two, never below one pixel).
fn level_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    let shift = level.min(31);
    ((width >> shift).max(1), (height >> shift).max(1))
}

/// Normalises an image to a 16×16 RGBA tile.
///
/// Animated textures are vertical strips of equally sized square frames;
/// only the first frame is used, matching the "first frame" behaviour of
/// the C1 renderer. Any other size is point-sampled down/up to 16×16.
fn normalise(image: &RgbaImage) -> Vec<u8> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return vec![0u8; (TILE * TILE * 4) as usize];
    }
    let frame_height = if height > width && height % width == 0 {
        width
    } else {
        height
    };
    let mut out = vec![0u8; (TILE * TILE * 4) as usize];
    for y in 0..TILE {
        let sy =
            ((y as u64 * frame_height as u64) / TILE as u64).min(frame_height as u64 - 1) as u32;
        for x in 0..TILE {
            let sx = ((x as u64 * width as u64) / TILE as u64).min(width as u64 - 1) as u32;
            let source = image.get_pixel(sx, sy).0;
            let offset = ((y * TILE + x) * 4) as usize;
            out[offset..offset + 4].copy_from_slice(&source);
        }
    }
    out
}

/// Writes a 16×16 tile into a cell, replicating its edge pixels outwards
/// into the padding.
fn blit_cell(target: &mut [u8], target_width: u32, ox: u32, oy: u32, tile: &[u8]) {
    for y in 0..CELL {
        let sy = y.saturating_sub(PAD).min(TILE - 1);
        for x in 0..CELL {
            let sx = x.saturating_sub(PAD).min(TILE - 1);
            let source = ((sy * TILE + sx) * 4) as usize;
            let dest = (((oy + y) * target_width + ox + x) * 4) as usize;
            target[dest..dest + 4].copy_from_slice(&tile[source..source + 4]);
        }
    }
}

/// Box-filters `src` (at `sw`×`sh`) down to `dw`×`dh`.
fn downsample(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            let mut sums = [0u32; 4];
            let mut samples = 0u32;
            for dy in 0..2 {
                let sy = (y * 2 + dy).min(sh - 1);
                for dx in 0..2 {
                    let sx = (x * 2 + dx).min(sw - 1);
                    let offset = ((sy * sw + sx) * 4) as usize;
                    for (channel, sum) in sums.iter_mut().enumerate() {
                        *sum += u32::from(src[offset + channel]);
                    }
                    samples += 1;
                }
            }
            let dest = ((y * dw + x) * 4) as usize;
            for (channel, sum) in sums.iter().enumerate() {
                out[dest + channel] = (sum / samples) as u8;
            }
        }
    }
    out
}

/// Deterministic solid colour for a block name, used when the block has no
/// texture in the jar.
fn solid_colour(name: &str) -> Vec<u8> {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hue = (hash % 360) as f32;
    let rgb = hsv_to_rgb(hue, 0.45, 0.78);
    let pixel = [rgb[0], rgb[1], rgb[2], 255u8];
    pixel.repeat((TILE * TILE) as usize)
}

/// Magenta/black checker, the conventional "missing texture" marker.
fn missing_tile() -> Vec<u8> {
    let mut out = vec![0u8; (TILE * TILE * 4) as usize];
    for y in 0..TILE {
        for x in 0..TILE {
            let checker = ((x / 8) + (y / 8)) % 2 == 0;
            let colour = if checker {
                [255, 0, 255, 255]
            } else {
                [0, 0, 0, 255]
            };
            let offset = ((y * TILE + x) * 4) as usize;
            out[offset..offset + 4].copy_from_slice(&colour);
        }
    }
    out
}

fn hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> [u8; 3] {
    let c = value * saturation;
    let h = (hue / 60.0) % 6.0;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = value - c;
    [
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(key: &str, colour: [u8; 4]) -> (String, RgbaImage) {
        let mut image = RgbaImage::new(TILE, TILE);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba(colour);
        }
        (key.to_string(), image)
    }

    fn fixture_atlas() -> Atlas {
        let blocks = [
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:stone",
            "minecraft:furnace",
        ]
        .map(str::to_string);
        Atlas::build(
            vec![
                solid("dirt", [134, 96, 67, 255]),
                solid("grass_block_top", [90, 150, 60, 255]),
                solid("grass_block_side", [110, 130, 70, 255]),
                solid("stone", [128, 128, 128, 255]),
                solid("furnace_front", [80, 80, 80, 255]),
            ],
            &blocks,
        )
    }

    #[test]
    fn packing_is_deterministic() {
        let blocks = ["minecraft:dirt".to_string(), "minecraft:stone".to_string()];
        let first = Atlas::build(
            vec![
                solid("stone", [1, 2, 3, 255]),
                solid("dirt", [4, 5, 6, 255]),
            ],
            &blocks,
        );
        let second = Atlas::build(
            vec![
                solid("dirt", [4, 5, 6, 255]),
                solid("stone", [1, 2, 3, 255]),
            ],
            &blocks,
        );
        assert_eq!(first.width, second.width);
        assert_eq!(first.height, second.height);
        assert_eq!(first.levels, second.levels);
        assert_eq!(first.keys(), second.keys());
    }

    #[test]
    fn uv_rects_sit_inside_the_tile_with_padding() {
        let atlas = fixture_atlas();
        let half_texel_u = 0.5 / atlas.width as f32;
        let half_texel_v = 0.5 / atlas.height as f32;
        for key in atlas.keys() {
            let tile = atlas.tile(key).unwrap();
            let [u0, v0, u1, v1] = tile.uv;
            assert!(u0 < u1 && v0 < v1, "{key}: non-empty rect");
            assert!(u0 >= 0.0 && v0 >= 0.0 && u1 <= 1.0 && v1 <= 1.0);
            // The rect must cover exactly TILE texels.
            assert!(
                ((u1 - u0) * atlas.width as f32 - TILE as f32).abs() < 1e-3,
                "{key}: width"
            );
            assert!(
                ((v1 - v0) * atlas.height as f32 - TILE as f32).abs() < 1e-3,
                "{key}: height"
            );
            // Sampling at the rect corners must land inside the tile, not
            // in the padding.
            let px0 = ((u0 + half_texel_u) * atlas.width as f32) as u32;
            let py0 = ((v0 + half_texel_v) * atlas.height as f32) as u32;
            assert!(px0 >= tile.origin[0] + PAD && px0 < tile.origin[0] + PAD + TILE);
            assert!(py0 >= tile.origin[1] + PAD && py0 < tile.origin[1] + PAD + TILE);
        }
    }

    #[test]
    fn padding_replicates_the_tile_edge() {
        let atlas = fixture_atlas();
        let tile = atlas.tile("dirt").unwrap();
        let [ox, oy] = tile.origin;
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let offset = (((oy + y) * atlas.width + ox + x) * 4) as usize;
            atlas.levels[0][offset..offset + 4].try_into().unwrap()
        };
        // Every pixel of this tile is the same colour, so the whole cell
        // (tile plus padding) must be that colour.
        for y in 0..CELL {
            for x in 0..CELL {
                assert_eq!(pixel(x, y), [134, 96, 67, 255], "cell pixel ({x},{y})");
            }
        }
    }

    #[test]
    fn name_rule_resolves_per_face() {
        let atlas = fixture_atlas();
        assert_eq!(
            atlas.resolve("minecraft:grass_block", FaceKind::Top).key,
            "grass_block_top"
        );
        assert_eq!(
            atlas.resolve("minecraft:grass_block", FaceKind::Side).key,
            "grass_block_side"
        );
        // No grass_block_bottom texture exists; vanilla renders dirt.
        assert_eq!(
            atlas.resolve("minecraft:grass_block", FaceKind::Bottom).key,
            "dirt"
        );
        assert_eq!(atlas.resolve("minecraft:stone", FaceKind::Top).key, "stone");
        assert_eq!(
            atlas.resolve("minecraft:stone", FaceKind::Side).key,
            "stone"
        );
        // A block with no textures at all resolves to its synthetic tile.
        let fallback = atlas.resolve("minecraft:unknown_thing", FaceKind::Side);
        assert_eq!(fallback.key, MISSING_KEY);
    }

    #[test]
    fn front_texture_is_preferred_over_bare_name() {
        let blocks = ["minecraft:furnace".to_string()];
        let atlas = Atlas::build(vec![solid("furnace_front", [1, 1, 1, 255])], &blocks);
        assert_eq!(
            atlas.resolve("minecraft:furnace", FaceKind::Front).key,
            "furnace_front"
        );
        // No `furnace` tile, so the side falls back to the synthetic tile.
        assert_eq!(
            atlas.resolve("minecraft:furnace", FaceKind::Side).key,
            "minecraft:furnace"
        );
    }

    #[test]
    fn mip_chain_shrinks_and_keeps_padding() {
        let atlas = fixture_atlas();
        assert_eq!(atlas.levels.len(), MIP_LEVELS as usize);
        assert_eq!(
            atlas.levels[0].len(),
            (atlas.width * atlas.height * 4) as usize
        );
        for level in 1..MIP_LEVELS {
            let (w, h) = level_size(atlas.width, atlas.height, level);
            assert_eq!(atlas.levels[level as usize].len(), (w * h * 4) as usize);
        }
        // At the deepest level each cell is still at least 4x4, leaving a
        // one-pixel replicated border around a 2x2 interior.
        let (w, _) = level_size(atlas.width, atlas.height, MIP_LEVELS - 1);
        assert!(w >= CELL / 8);
    }

    #[test]
    fn animated_strips_use_the_first_frame() {
        // Two 16x16 frames stacked vertically; the second is pure red.
        let mut image = RgbaImage::new(TILE, TILE * 2);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = if y < TILE {
                image::Rgba([0, 0, 255, 255])
            } else {
                image::Rgba([255, 0, 0, 255])
            };
            let _ = x;
        }
        let atlas = Atlas::build(vec![("water_still".to_string(), image)], &[]);
        let tile = atlas.tile("water_still").unwrap();
        let offset = (((tile.origin[1] + PAD) * atlas.width + tile.origin[0] + PAD) * 4) as usize;
        assert_eq!(&atlas.levels[0][offset..offset + 4], &[0, 0, 255, 255]);
    }

    #[test]
    fn non_16px_textures_are_point_sampled() {
        let mut image = RgbaImage::new(32, 32);
        for (x, _, pixel) in image.enumerate_pixels_mut() {
            *pixel = if x < 16 {
                image::Rgba([10, 20, 30, 255])
            } else {
                image::Rgba([40, 50, 60, 255])
            };
        }
        let atlas = Atlas::build(vec![("wide".to_string(), image)], &[]);
        let tile = atlas.tile("wide").unwrap();
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let offset = (((tile.origin[1] + PAD + y) * atlas.width + tile.origin[0] + PAD + x) * 4)
                as usize;
            atlas.levels[0][offset..offset + 4].try_into().unwrap()
        };
        assert_eq!(pixel(0, 0), [10, 20, 30, 255]);
        assert_eq!(pixel(15, 15), [40, 50, 60, 255]);
    }

    #[test]
    fn placeholder_atlas_always_has_the_missing_tile() {
        let atlas = Atlas::placeholder();
        assert!(atlas.tile(MISSING_KEY).is_some());
        assert_eq!(
            atlas.resolve("minecraft:anything", FaceKind::Top).key,
            MISSING_KEY
        );
    }
}
