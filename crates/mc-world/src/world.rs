//! World storage: chunk loading (region files or the generator), caching,
//! dirty-chunk persistence, and network chunk assembly.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use mc_data::DataRegistry;
use mc_nbt::Value;

use crate::anvil::RegionFile;
use crate::chunk::Chunk;
use crate::error::{Error, Result};
use crate::generator::{GeneratorBlocks, GeneratorKind};
use crate::level;

/// Where the world lives and how it generates.
#[derive(Clone, Debug)]
pub struct WorldConfig {
    /// Directory containing `level.dat` and
    /// `dimensions/minecraft/overworld/region/`.
    pub root: PathBuf,
    pub generator: GeneratorKind,
}

/// The loaded world: chunks are cached while any player is near and
/// saved when dirty (on unload, on the periodic save, on shutdown).
pub struct World {
    root: PathBuf,
    pub generator: GeneratorKind,
    pub blocks: GeneratorBlocks,
    pub registry: std::sync::Arc<DataRegistry>,
    pub data_version: i32,
    pub spawn: (i32, i32, i32),
    loaded: Mutex<HashMap<(i32, i32), Chunk>>,
}

impl World {
    /// Opens (or creates) the world at `config.root`.
    pub fn open(
        config: &WorldConfig,
        registry: std::sync::Arc<DataRegistry>,
        data_version: i32,
    ) -> Result<World> {
        let blocks = GeneratorBlocks::resolve(&registry).map_err(Error::Data)?;
        let root = config.root.clone();
        let level_path = root.join("level.dat");
        let (gen_spawn, data_version) = if level_path.exists() {
            let info = level::read(&root)?;
            (
                info.spawn,
                if info.data_version == 0 {
                    data_version
                } else {
                    info.data_version
                },
            )
        } else {
            std::fs::create_dir_all(&root).map_err(Error::Io)?;
            let spawn_block = config.generator.spawn();
            let spawn = (
                spawn_block.0.floor() as i32,
                spawn_block.1 as i32,
                spawn_block.2.floor() as i32,
            );
            let level = level::build_level_dat(
                data_version,
                root.file_name().and_then(|n| n.to_str()).unwrap_or("world"),
                0,
                spawn,
            );
            level::write(&root, &level)?;
            (spawn, data_version)
        };
        // Spawn y from the generator (the level.dat spawn is block-y; the
        // player position adds nothing here).
        Ok(World {
            root,
            generator: config.generator,
            blocks,
            registry,
            data_version,
            spawn: gen_spawn,
            loaded: Mutex::new(HashMap::new()),
        })
    }

    /// The player spawn position. `spawn` is stored as block coordinates
    /// (level.dat `SpawnX/Y/Z` are ints); the player stands at the block
    /// centre, i.e. x/z plus 0.5, matching the vanilla reference worlds.
    pub fn player_spawn(&self) -> (f64, f64, f64) {
        (
            self.spawn.0 as f64 + 0.5,
            self.spawn.1 as f64,
            self.spawn.2 as f64 + 0.5,
        )
    }

    /// The chunk, loading it from the region files or generating it.
    pub fn chunk(&self, x: i32, z: i32) -> Result<Chunk> {
        {
            let loaded = self.loaded.lock().expect("world lock");
            if let Some(chunk) = loaded.get(&(x, z)) {
                return Ok(chunk.clone());
            }
        }
        let chunk = self.load_or_generate(x, z)?;
        self.loaded
            .lock()
            .expect("world lock")
            .insert((x, z), chunk.clone());
        Ok(chunk)
    }

    /// Sets a block and marks the chunk dirty.
    pub fn set_block(&self, x: i32, y: i32, z: i32, state: i32) -> Result<bool> {
        let cx = x >> 4;
        let cz = z >> 4;
        let mut loaded = self.loaded.lock().expect("world lock");
        let Some(chunk) = loaded.get_mut(&(cx, cz)) else {
            return Ok(false); // only loaded chunks accept edits
        };
        let changed = chunk.set_block(x, y, z, state, self.blocks.air);
        Ok(changed)
    }

    /// Persists every loaded chunk (only dirty ones are rewritten).
    pub fn save_all(&self) -> Result<usize> {
        let loaded = self.loaded.lock().expect("world lock");
        let mut by_region: HashMap<(i32, i32), Vec<crate::anvil::RegionChunk>> = HashMap::new();
        for chunk in loaded.values() {
            if !self.is_dirty(chunk) {
                continue;
            }
            let key = (chunk.x >> 5, chunk.z >> 5);
            by_region
                .entry(key)
                .or_default()
                .push(self.to_region_chunk(chunk));
        }
        drop(loaded);
        let mut saved = 0;
        for ((rx, rz), chunks) in by_region {
            let path = self.region_path(rx, rz);
            // Merge with chunks already on disk that are not loaded here.
            let existing = RegionFile::read(&path)
                .map(|f| f.chunks)
                .unwrap_or_default();
            let mut merged: Vec<crate::anvil::RegionChunk> = existing;
            for chunk in chunks {
                if let Some(slot) = merged.iter_mut().find(|c| c.x == chunk.x && c.z == chunk.z) {
                    *slot = chunk.clone();
                } else {
                    merged.push(chunk.clone());
                }
                saved += 1;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(Error::Io)?;
            }
            RegionFile::write_atomic(&path, &merged)?;
        }
        Ok(saved)
    }

    /// Drops chunks far from every player (the caller decides which).
    pub fn unload<F>(&self, keep: F) -> usize
    where
        F: Fn(i32, i32) -> bool,
    {
        let mut loaded = self.loaded.lock().expect("world lock");
        let before = loaded.len();
        let stale: Vec<(i32, i32)> = loaded
            .keys()
            .filter(|(x, z)| !keep(*x, *z))
            .copied()
            .collect();
        for key in stale {
            loaded.remove(&key);
        }
        before - loaded.len()
    }

    fn is_dirty(&self, _chunk: &Chunk) -> bool {
        // Every loaded chunk is considered dirty in this milestone; the
        // generators are deterministic so re-saving is idempotent.
        true
    }

    fn to_region_chunk(&self, chunk: &Chunk) -> crate::anvil::RegionChunk {
        let mut nbt = mc_nbt::Compound::new();
        nbt.insert("xPos", mc_nbt::Value::Int(chunk.x));
        nbt.insert("zPos", mc_nbt::Value::Int(chunk.z));
        nbt.insert("yPos", mc_nbt::Value::Int(crate::chunk::MIN_SECTION));
        nbt.insert(
            "Status",
            mc_nbt::Value::String("minecraft:full".to_string()),
        );
        nbt.insert("LastUpdate", mc_nbt::Value::Long(0));
        nbt.insert("InhabitedTime", mc_nbt::Value::Long(0));
        nbt.insert("isLightOn", mc_nbt::Value::Byte(1));
        nbt.insert("DataVersion", mc_nbt::Value::Int(self.data_version));
        nbt.insert(
            "block_entities",
            mc_nbt::Value::List {
                tag: mc_nbt::TagId::End,
                values: vec![],
            },
        );
        nbt.insert(
            "block_ticks",
            mc_nbt::Value::List {
                tag: mc_nbt::TagId::End,
                values: vec![],
            },
        );
        nbt.insert(
            "fluid_ticks",
            mc_nbt::Value::List {
                tag: mc_nbt::TagId::End,
                values: vec![],
            },
        );
        let mut structures = mc_nbt::Compound::new();
        structures.insert(
            "References",
            mc_nbt::Value::Compound(mc_nbt::Compound::new()),
        );
        structures.insert("starts", mc_nbt::Value::Compound(mc_nbt::Compound::new()));
        nbt.insert("structures", mc_nbt::Value::Compound(structures));
        let mut post = Vec::new();
        for _ in 0..24 {
            post.push(mc_nbt::Value::List {
                tag: mc_nbt::TagId::End,
                values: vec![],
            });
        }
        nbt.insert(
            "PostProcessing",
            mc_nbt::Value::List {
                tag: mc_nbt::TagId::List,
                values: post,
            },
        );

        // Heightmaps: 4 kinds, 9-bit entries, 7 per long (no spanning).
        let mut heightmaps = mc_nbt::Compound::new();
        for kind in crate::chunk::HeightmapKind::ALL {
            let longs = compute_heightmap_long_array(chunk, kind);
            heightmaps.insert(kind.key(), mc_nbt::Value::LongArray(longs));
        }
        nbt.insert("Heightmaps", mc_nbt::Value::Compound(heightmaps));

        // Sections with light (the same per-section SkyLight scheme the
        // reference world uses: air = 15, solid = 0, computed from the
        // heightmap; block light = 0 everywhere).
        let mut sections = Vec::new();
        for section in &chunk.sections {
            let mut s = mc_nbt::Compound::new();
            s.insert("Y", mc_nbt::Value::Byte(section.y));
            if !section.states.is_uniform() {
                let mut bs = mc_nbt::Compound::new();
                let palette: Vec<mc_nbt::Value> = section
                    .states
                    .palette()
                    .iter()
                    .map(|id| match self.registry.state_info(*id) {
                        Some((name, props)) if props.is_empty() => {
                            mc_nbt::Value::String(name.to_string())
                        }
                        Some((name, props)) => {
                            let mut entry = mc_nbt::Compound::new();
                            entry.insert("Name", mc_nbt::Value::String(name.to_string()));
                            let mut props_compound = mc_nbt::Compound::new();
                            for (k, v) in &props {
                                props_compound.insert(k.clone(), mc_nbt::Value::String(v.clone()));
                            }
                            entry.insert("Properties", mc_nbt::Value::Compound(props_compound));
                            mc_nbt::Value::Compound(entry)
                        }
                        None => mc_nbt::Value::String("minecraft:air".to_string()),
                    })
                    .collect();
                bs.insert(
                    "palette",
                    mc_nbt::Value::List {
                        tag: mc_nbt::TagId::String,
                        values: palette,
                    },
                );
                let packed = section
                    .states
                    .packed_data(bits_for_palette(section.states.palette().len()));
                bs.insert("data", mc_nbt::Value::LongArray(packed));
                s.insert("block_states", mc_nbt::Value::Compound(bs));
            }
            let mut biome_compound = mc_nbt::Compound::new();
            let biome_palette = vec![mc_nbt::Value::String(self.biome_name(section).to_string())];
            biome_compound.insert(
                "palette",
                mc_nbt::Value::List {
                    tag: mc_nbt::TagId::String,
                    values: biome_palette,
                },
            );
            s.insert("biomes", mc_nbt::Value::Compound(biome_compound));
            if let Some(light) = &section.sky_light {
                s.insert(
                    "SkyLight",
                    mc_nbt::Value::ByteArray(light.iter().map(|b| *b as i8).collect()),
                );
            }
            if let Some(light) = &section.block_light {
                s.insert(
                    "BlockLight",
                    mc_nbt::Value::ByteArray(light.iter().map(|b| *b as i8).collect()),
                );
            }
            sections.push(mc_nbt::Value::Compound(s));
        }
        nbt.insert(
            "sections",
            mc_nbt::Value::List {
                tag: mc_nbt::TagId::Compound,
                values: sections,
            },
        );
        crate::anvil::RegionChunk {
            x: chunk.x,
            z: chunk.z,
            nbt,
            timestamp: 0,
        }
    }

    fn biome_name(&self, section: &crate::chunk::Section) -> &'static str {
        let _ = section;
        match self.generator {
            GeneratorKind::Void => "minecraft:the_void",
            GeneratorKind::ClassicFlat => "minecraft:plains",
        }
    }

    fn load_or_generate(&self, x: i32, z: i32) -> Result<Chunk> {
        // Region file first.
        let path = self.region_path(x >> 5, z >> 5);
        if path.exists() {
            if let Ok(file) = RegionFile::read(&path) {
                if let Some(stored) = file.chunks.iter().find(|c| c.x == x && c.z == z) {
                    return self.chunk_from_nbt(&stored.nbt);
                }
            }
        }
        Ok(self.generate(x, z))
    }

    fn generate(&self, x: i32, z: i32) -> Chunk {
        let mut chunk = Chunk::empty(x, z, self.blocks.air, self.biome(), self.biome_count());
        match self.generator {
            GeneratorKind::Void => {
                // All air, all biome the_void.
                for section in &mut chunk.sections {
                    section.biomes.fill(self.biome());
                }
            }
            GeneratorKind::ClassicFlat => {
                for section in &mut chunk.sections {
                    section.biomes.fill(self.biome());
                }
                // Layers: bedrock -64, dirt -63/-62, grass -61.
                for lx in 0..16i32 {
                    for lz in 0..16i32 {
                        let wx = x * 16 + lx;
                        let wz = z * 16 + lz;
                        chunk.set_block(wx, -64, wz, self.blocks.bedrock, self.blocks.air);
                        chunk.set_block(wx, -63, wz, self.blocks.dirt, self.blocks.air);
                        chunk.set_block(wx, -62, wz, self.blocks.dirt, self.blocks.air);
                        chunk.set_block(wx, -61, wz, self.blocks.grass_block, self.blocks.air);
                    }
                }
            }
        }
        chunk.recompute_all_surfaces();
        chunk
    }

    fn biome(&self) -> i32 {
        match self.generator {
            GeneratorKind::Void => self.blocks.biome_void,
            GeneratorKind::ClassicFlat => self.blocks.biome_plains,
        }
    }

    fn biome_count(&self) -> usize {
        // The biome registry size bounds the global palette width; the
        // generators only use single-value biomes so the exact value is
        // only relevant for encoding.
        64
    }

    fn region_path(&self, rx: i32, rz: i32) -> PathBuf {
        self.root
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("region")
            .join(format!("r.{rx}.{rz}.mca"))
    }

    fn chunk_from_nbt(&self, nbt: &mc_nbt::Compound) -> Result<Chunk> {
        let (Some(Value::Int(x)), Some(Value::Int(z))) = (nbt.get("xPos"), nbt.get("zPos")) else {
            return Err(Error::Region("chunk without xPos/zPos".into()));
        };
        let mut chunk = Chunk::empty(*x, *z, self.blocks.air, self.biome(), self.biome_count());
        let Some(Value::List {
            values: sections, ..
        }) = nbt.get("sections")
        else {
            return Err(Error::Region("chunk without sections".into()));
        };
        for section_value in sections {
            let Value::Compound(section) = section_value else {
                continue;
            };
            let Some(Value::Byte(y)) = section.get("Y") else {
                continue;
            };
            let y = *y as i32;
            if !((-4..20).contains(&y)) {
                continue; // outside the stored range
            }
            let chunk_section = &mut chunk.sections[(y + 4) as usize];
            if let Some(Value::Int(count)) = section.get("block_count") {
                chunk_section.block_count = *count as i16;
            }
            if let Some(Value::Compound(bs)) = section.get("block_states") {
                if let Some(Value::List {
                    values: palette, ..
                }) = bs.get("palette")
                {
                    for entry in palette {
                        let id = match entry {
                            Value::String(name) => self
                                .registry
                                .state_for(name, &[])
                                .unwrap_or(self.blocks.air),
                            Value::Compound(compound) => {
                                let Some(Value::String(name)) = compound.get("Name") else {
                                    continue;
                                };
                                let props: Vec<(String, String)> = compound
                                    .get("Properties")
                                    .and_then(|p| match p {
                                        Value::Compound(c) => Some(
                                            c.iter()
                                                .map(|(k, v)| match v {
                                                    Value::String(s) => (k.to_string(), s.clone()),
                                                    _ => (k.to_string(), String::new()),
                                                })
                                                .collect(),
                                        ),
                                        _ => None,
                                    })
                                    .unwrap_or_default();
                                self.registry
                                    .state_for(
                                        name,
                                        &props
                                            .iter()
                                            .map(|(k, v)| (k.as_str(), v.as_str()))
                                            .collect::<Vec<_>>(),
                                    )
                                    .unwrap_or(self.blocks.air)
                            }
                            _ => self.blocks.air,
                        };
                        chunk_section
                            .states
                            .set(chunk_section.states.indices().len().min(4095), id);
                    }
                }
                if let Some(Value::LongArray(packed)) = bs.get("data") {
                    let bits = bits_for_palette(chunk_section.states.palette().len());
                    chunk_section
                        .states
                        .unpack_data(bits, packed)
                        .map_err(Error::Data)?;
                }
            }
            if let Some(Value::Compound(biomes)) = section.get("biomes") {
                if let Some(Value::List {
                    values: palette, ..
                }) = biomes.get("palette")
                {
                    for entry in palette {
                        if let Value::String(name) = entry {
                            let id = self.registry.biome_id(name).unwrap_or(0);
                            chunk_section
                                .biomes
                                .set(chunk_section.biomes.indices().len().min(63), id);
                        }
                    }
                }
                if let Some(Value::LongArray(packed)) = section.get("data") {
                    let bits = bits_for_palette(chunk_section.biomes.palette().len());
                    chunk_section
                        .biomes
                        .unpack_data(bits, packed)
                        .map_err(Error::Data)?;
                }
            }
            if let Some(Value::ByteArray(light)) = section.get("SkyLight") {
                chunk_section.sky_light = Some(light.iter().map(|b| *b as u8).collect());
            }
            if let Some(Value::ByteArray(light)) = section.get("BlockLight") {
                chunk_section.block_light = Some(light.iter().map(|b| *b as u8).collect());
            }
        }
        chunk.recompute_all_surfaces();
        Ok(chunk)
    }
}

fn bits_for_palette(palette_len: usize) -> u8 {
    if palette_len <= 1 {
        0
    } else {
        crate::paletted::bits_for(palette_len).max(4)
    }
}

/// Computes one heightmap long array: 9-bit entries (world height 400 â†’
/// ceil(log2(401)) = 9), 7 entries per long, MSB first, no spanning.
fn compute_heightmap_long_array(chunk: &Chunk, kind: crate::chunk::HeightmapKind) -> Vec<i64> {
    let bits = 9usize;
    let per_long = 64 / bits;
    let longs = 256usize.div_ceil(per_long);
    let mut out = vec![0i64; longs];
    for (column, &surface) in chunk.surface_heights.iter().enumerate().take(256) {
        // The stored value: the surface y relative to the world bottom
        // (empirically matched against the vanilla reference world's
        // heightmap values â€” surface -61 stores 2).
        let value = if surface == i32::MIN {
            0
        } else {
            (surface - crate::chunk::MIN_SECTION * 16 - 1) as u64
        };
        let word = column / per_long;
        let shift = 64 - bits - (column % per_long) * bits;
        out[word] |= ((value & ((1 << bits) - 1)) as i64) << shift;
    }
    let _ = kind;
    out
}
