//! Void and classic-superflat world generators.

/// What fills a generated world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratorKind {
    /// All air (the captured void reference world).
    Void,
    /// Bedrock at the bottom, two dirt layers, grass on top — the
    /// classic superflat preset.
    ClassicFlat,
}

impl GeneratorKind {
    /// Parses the `level-type`-style setting value.
    pub fn from_setting(value: &str) -> Option<GeneratorKind> {
        match value.trim() {
            "void" => Some(GeneratorKind::Void),
            "flat" | "superflat" | "classic" => Some(GeneratorKind::ClassicFlat),
            _ => None,
        }
    }

    /// The surface y (the y of the highest solid block) for this
    /// generator. Matches the captured vanilla reference worlds.
    pub fn surface_y(&self) -> Option<i32> {
        match self {
            GeneratorKind::Void => None,
            // bedrock -64, dirt -63/-62, grass -61.
            GeneratorKind::ClassicFlat => Some(-61),
        }
    }

    /// The spawn position used by the vanilla reference worlds.
    pub fn spawn(&self) -> (f64, f64, f64) {
        match self {
            // The captured vanilla void world spawns the player in the air
            // above the void floor.
            GeneratorKind::Void => (8.5, -64.0, 8.5),
            // The captured vanilla classic flat spawns on the grass.
            GeneratorKind::ClassicFlat => (4.5, -60.0, 5.5),
        }
    }
}

/// Block ids used by the generators, resolved from the data registry.
pub struct GeneratorBlocks {
    pub air: i32,
    pub bedrock: i32,
    pub dirt: i32,
    pub grass_block: i32,
    /// Biome registry ids.
    pub biome_void: i32,
    pub biome_plains: i32,
}

pub struct GeneratorBlocksLookup;

impl GeneratorBlocks {
    /// Resolves the ids; errors name the missing block/biome exactly.
    pub fn resolve(
        registry: &mc_data::DataRegistry,
    ) -> std::result::Result<GeneratorBlocks, String> {
        let air = registry
            .state_for("minecraft:air", &[])
            .ok_or("minecraft:air")?;
        let bedrock = registry
            .state_for("minecraft:bedrock", &[])
            .ok_or("minecraft:bedrock")?;
        let dirt = registry
            .state_for("minecraft:dirt", &[])
            .ok_or("minecraft:dirt")?;
        let grass_block = registry
            .state_for("minecraft:grass_block", &[])
            .ok_or("minecraft:grass_block")?;
        let biome_void = registry
            .biome_id("minecraft:the_void")
            .ok_or("biome minecraft:the_void (registry id)")?;
        let biome_plains = registry
            .biome_id("minecraft:plains")
            .ok_or("biome minecraft:plains (registry id)")?;
        Ok(GeneratorBlocks {
            air,
            bedrock,
            dirt,
            grass_block,
            biome_void,
            biome_plains,
        })
    }
}
