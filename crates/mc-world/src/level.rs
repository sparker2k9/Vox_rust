//! `level.dat` reading and writing (gzip NBT, root name `""`).
//!
//! Reading preserves everything (the vanilla fields live under `Data`);
//! writing produces a minimal level.dat valid for the generators this
//! crate ships (void / classic superflat).

use std::path::Path;

use mc_nbt::{Compound, Value};

use crate::error::{Error, Result};

/// The facts the server needs from a level file.
#[derive(Clone, Debug, Default)]
pub struct LevelInfo {
    pub data_version: i32,
    pub seed: i64,
    pub spawn: (i32, i32, i32),
    pub level_name: String,
}

/// Reads `level.dat` from a world directory.
pub fn read(world_dir: &Path) -> Result<LevelInfo> {
    let bytes = std::fs::read(world_dir.join("level.dat")).map_err(Error::Io)?;
    let (_name, root) = mc_nbt::from_bytes_auto(&bytes)?;
    let mut root = root;
    let root = match &mut root {
        Value::Compound(root) => std::mem::take(root),
        _ => return Err(Error::Region("level.dat root is not a compound".into())),
    };
    let Some(Value::Compound(data)) = root.get("Data") else {
        return Err(Error::Region("level.dat missing Data compound".into()));
    };
    let int = |name: &str| -> i32 {
        match data.get(name) {
            Some(Value::Int(v)) => *v,
            _ => 0,
        }
    };
    let long = |name: &str| -> i64 {
        match data.get(name) {
            Some(Value::Long(v)) => *v,
            _ => 0,
        }
    };
    let seed = data
        .get("WorldGenSettings")
        .and_then(|w| match w {
            Value::Compound(c) => c.get("seed").and_then(|v| match v {
                Value::Long(l) => Some(*l),
                _ => None,
            }),
            _ => None,
        })
        .unwrap_or_else(|| long("RandomSeed"));
    let level_name = data
        .get("LevelName")
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_default();
    Ok(LevelInfo {
        data_version: int("DataVersion"),
        seed,
        spawn: (int("SpawnX"), int("SpawnY"), int("SpawnZ")),
        level_name,
    })
}

/// Builds a minimal `level.dat` compound for a new world.
///
/// `data_version` must be the installed game's DataVersion so vanilla
/// accepts the file.
pub fn build_level_dat(
    data_version: i32,
    level_name: &str,
    seed: i64,
    spawn: (i32, i32, i32),
) -> Compound {
    let mut version = Compound::new();
    version.insert("Id", Value::Int(data_version));
    version.insert("Name", Value::String("26.3".to_string()));
    version.insert("Snapshot", Value::Byte(0));
    version.insert("Series", Value::Int(0));

    let mut generator = Compound::new();
    generator.insert("type", Value::String("minecraft:flat".to_string()));
    let mut flat_settings = Compound::new();
    let mut layers = Vec::new();
    for (name, height) in [
        ("minecraft:bedrock", 1),
        ("minecraft:dirt", 2),
        ("minecraft:grass_block", 1),
    ] {
        let mut layer = Compound::new();
        layer.insert("block_name", Value::String(name.to_string()));
        layer.insert("height", Value::Int(height));
        layers.push(Value::Compound(layer));
    }
    flat_settings.insert(
        "layers",
        Value::List {
            tag: mc_nbt::TagId::Compound,
            values: layers,
        },
    );
    flat_settings.insert("biome", Value::String("minecraft:plains".to_string()));
    generator.insert("settings", Value::Compound(flat_settings));
    generator.insert("seed", Value::Long(seed));

    let mut overworld = Compound::new();
    overworld.insert("type", Value::String("minecraft:overworld".to_string()));
    overworld.insert("generator", Value::Compound(generator));

    let mut dimensions = Compound::new();
    dimensions.insert("minecraft:overworld", Value::Compound(overworld));

    let mut world_gen = Compound::new();
    world_gen.insert("bonus_chest", Value::Byte(0));
    world_gen.insert("dimensions", Value::Compound(dimensions));
    world_gen.insert("seed", Value::Long(seed));

    let mut data = Compound::new();
    data.insert("AllowCommands", Value::Byte(1));
    data.insert("DataVersion", Value::Int(data_version));
    data.insert("DayTime", Value::Long(0));
    data.insert("Difficulty", Value::Byte(0));
    data.insert("GameType", Value::Int(1));
    data.insert("LevelName", Value::String(level_name.to_string()));
    data.insert("SpawnX", Value::Int(spawn.0));
    data.insert("SpawnY", Value::Int(spawn.1));
    data.insert("SpawnZ", Value::Int(spawn.2));
    data.insert("WorldGenSettings", Value::Compound(world_gen));
    data.insert("version", Value::Int(19133));

    let mut root = Compound::new();
    root.insert("Data", Value::Compound(data));
    root
}

/// Writes a `level.dat` (gzipped) into a world directory.
pub fn write(world_dir: &Path, level: &Compound) -> Result<()> {
    let bytes = mc_nbt::to_vec_gzip("", &Value::Compound(level.clone()))?;
    std::fs::write(world_dir.join("level.dat"), bytes).map_err(Error::Io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_level_dat_round_trips() {
        let level = build_level_dat(5023, "test", 12345, (0, -60, 0));
        let bytes = mc_nbt::to_vec_gzip("", &Value::Compound(level.clone())).unwrap();
        let (_name, back) = mc_nbt::from_bytes_auto(&bytes).unwrap();
        let mut back = back;
        let back = match &mut back {
            Value::Compound(back) => std::mem::take(back),
            _ => panic!("root"),
        };
        let Some(Value::Compound(data)) = back.get("Data") else {
            panic!("Data");
        };
        assert_eq!(data.get("DataVersion"), Some(&Value::Int(5023)));
        assert_eq!(data.get("SpawnY"), Some(&Value::Int(-60)));
        let Some(Value::Compound(wg)) = data.get("WorldGenSettings") else {
            panic!("WorldGenSettings");
        };
        assert_eq!(wg.get("seed"), Some(&Value::Long(12345)));
    }
}
