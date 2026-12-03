//! Differential validation against the vanilla reference world and the
//! captured flat-world chunk packets (skipped when the reference files
//! or captures are absent).

use mc_data::DataRegistry;
use mc_world::anvil::RegionFile;
use mc_world::network::decode_chunk_data;

fn repo_path(rel: &str) -> Option<std::path::PathBuf> {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let p = base.join(rel);
    p.exists().then_some(p)
}

#[test]
fn anvil_chunk_decodes_to_expected_layers() {
    let Some(region) = repo_path("reference/world/dimensions/minecraft/overworld/region/r.0.0.mca")
    else {
        eprintln!("skipping: no reference world in reference/");
        return;
    };
    let file = RegionFile::read(&region).expect("reference region reads");
    let chunk = file
        .chunks
        .iter()
        .find(|c| c.x == 0 && c.z == 0)
        .expect("chunk 0,0 in reference world");

    // The classic flat layers must be present in section Y=-4.
    let sections = chunk.nbt.get("sections").expect("sections");
    let mc_nbt::Value::List { values, .. } = sections else {
        panic!("sections not a list");
    };
    let mut found_layers = false;
    let mut bottom_palette = Vec::new();
    for section in values {
        let mc_nbt::Value::Compound(s) = section else {
            continue;
        };
        let Some(mc_nbt::Value::Byte(y)) = s.get("Y") else {
            continue;
        };
        if *y != -4 {
            continue;
        }
        let Some(mc_nbt::Value::Compound(bs)) = s.get("block_states") else {
            continue;
        };
        let Some(mc_nbt::Value::List {
            values: palette, ..
        }) = bs.get("palette")
        else {
            continue;
        };
        for entry in palette {
            if let mc_nbt::Value::String(name) = entry {
                bottom_palette.push(name.clone());
            }
        }
        found_layers = true;
    }
    assert!(found_layers, "section Y=-4 present");
    assert_eq!(
        bottom_palette,
        vec![
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:air"
        ]
    );
}

#[test]
fn captured_chunk_data_decodes_with_global_palette() {
    let Some(capture) = repo_path("captures/vanilla-flat-chunks.jsonl") else {
        eprintln!("skipping: no flat-world capture in captures/");
        return;
    };
    let raw = std::fs::read_to_string(&capture).expect("capture");
    let mut hex = String::new();
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() == Some("play") && v["id"].as_i64() == Some(0x2E) {
            hex = v["hex"].as_str().unwrap_or_default().to_string();
            break;
        }
    }
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();

    // Parse: [id][cx Int][cz Int][heightmaps count][data len][data...]
    let mut p = mc_protocol::cursor::PacketCursor::new(&bytes);
    let _id = p.varint().unwrap();
    let _cx = p.i32().unwrap();
    let _cz = p.i32().unwrap();
    let hm_count = p.varint().unwrap();
    assert_eq!(hm_count, 3, "vanilla sends MBNL + MB + WORLD_SURFACE");
    for _ in 0..hm_count {
        let _ty = p.varint().unwrap();
        let longs = p.varint().unwrap() as usize;
        assert_eq!(longs, 37, "9-bit entries, 7 per long, 256 columns");
        // Skip the longs.
        for _ in 0..longs {
            let _ = p.u64().unwrap();
        }
    }
    let data_len = p.varint().unwrap() as usize;
    let data = p.bytes(data_len).unwrap();

    let sections = decode_chunk_data(data, 24).expect("sections decode");
    let bottom = &sections[0];
    assert_eq!(bottom.block_count, 1024);
    assert_eq!(bottom.bits, 4);
    // The palette holds global state ids: [bedrock=88, dirt=10, grass=9, air=0]
    // for the classic flat layers (cross-checked against blocks.json).
    assert_eq!(bottom.palette, vec![88, 10, 9, 0]);
    // The packed longs must match the region file's section data for the
    // same chunk: 16 longs per y-layer (16 entries x 4 bits). Longs 0-15
    // = y=-64 (bedrock, index 0), 16-47 = y=-63/-62 (dirt, index 1),
    // 48-63 = y=-61 (grass, index 2), 64-255 = air (index 3).
    assert_eq!(bottom.packed[0], 0);
    assert_eq!(bottom.packed[15], 0);
    assert_eq!(bottom.packed[16], 0x1111_1111_1111_1111);
    assert_eq!(bottom.packed[47], 0x1111_1111_1111_1111);
    assert_eq!(bottom.packed[48], 0x2222_2222_2222_2222);
    assert_eq!(bottom.packed[63], 0x2222_2222_2222_2222);
    assert_eq!(bottom.packed[64], 0x3333_3333_3333_3333);
    assert_eq!(bottom.packed[255], 0x3333_3333_3333_3333);
    // Biomes: single-value plains (registry id 41).
    assert_eq!(bottom.biome_single, Some(41));
}

#[test]
fn data_registry_matches_captured_palette_ids() {
    let Some(reports) = repo_path("cache/data-generator/reports") else {
        eprintln!("skipping: no data-generator reports in cache/");
        return;
    };
    let registry = DataRegistry::load(&reports).expect("reports load");
    let air_id = registry.state_for("minecraft:air", &[]).expect("air");
    assert_eq!(air_id, 0);
    assert_eq!(registry.state_for("minecraft:bedrock", &[]), Some(88));
    assert_eq!(registry.state_for("minecraft:dirt", &[]), Some(10));
    assert_eq!(registry.state_for("minecraft:grass_block", &[]), Some(9));
    assert_eq!(registry.state_for("minecraft:air", &[]), Some(0));
    // Biome ids are NOT in the registries report; they are capture-derived
    // from the vanilla Registry Data (plains=41, the_void=59 for protocol
    // 777) and provided by the built-in table in mc-data.
    assert_eq!(registry.biome_id("minecraft:plains"), Some(41));
    assert_eq!(registry.biome_id("minecraft:the_void"), Some(59));
}

/// Decodes a 26.3 light payload into per-voxel 0–15 values for both
/// layers, applying the section-mask semantics from
/// `ClientPacketListener.readSectionList`.
fn decode_light_voxels(light: &[u8], sections: usize) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let rv = |buf: &[u8], pos: &mut usize| -> usize {
        let mut result = 0usize;
        let mut shift = 0;
        loop {
            let b = buf[*pos];
            *pos += 1;
            result |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        result
    };

    let mut pos = 0usize;
    let mut masks = Vec::new();
    for _ in 0..4 {
        let n = rv(light, &mut pos);
        let raw = &light[pos..pos + n];
        pos += n;
        masks.push(
            (0..n * 8)
                .filter(|i| raw[i / 8] >> (i % 8) & 1 == 1)
                .collect::<Vec<_>>(),
        );
    }

    let mut layers = Vec::new();
    for (mask_index, default) in [(0usize, 15u8), (1, 0)] {
        let mut decoded: Vec<Option<Vec<u8>>> = vec![None; sections];
        let mut arrays = Vec::new();
        for _ in 0..rv(light, &mut pos) {
            let n = rv(light, &mut pos);
            arrays.push(light[pos..pos + n].to_vec());
            pos += n;
        }
        for (i, &section) in masks[mask_index].iter().enumerate() {
            decoded[section] = Some(arrays[i].clone());
        }
        for &section in &masks[mask_index + 2] {
            decoded[section] = Some(vec![0u8; 2048]);
        }
        layers.push(
            decoded
                .into_iter()
                .map(|layer| match layer {
                    Some(bytes) => (0..4096)
                        .map(|i| {
                            let byte = bytes[i / 2];
                            if i.is_multiple_of(2) {
                                byte & 15
                            } else {
                                byte >> 4
                            }
                        })
                        .collect(),
                    None => vec![default; 4096],
                })
                .collect::<Vec<Vec<u8>>>(),
        );
    }
    assert_eq!(pos, light.len(), "light payload fully consumed");
    (layers.remove(0), layers.remove(0))
}

/// Splits a captured `level_chunk_with_light` body into its light payload.
fn capture_light_payload(body: &[u8]) -> &[u8] {
    let mut p = mc_protocol::cursor::PacketCursor::new(body);
    let _id = p.varint().unwrap();
    let _cx = p.i32().unwrap();
    let _cz = p.i32().unwrap();
    let hm = p.varint().unwrap();
    for _ in 0..hm {
        let _ty = p.varint().unwrap();
        let longs = p.varint().unwrap() as usize;
        for _ in 0..longs {
            let _ = p.u64().unwrap();
        }
    }
    let data_len = p.varint().unwrap() as usize;
    p.bytes(data_len).unwrap();
    let be = p.varint().unwrap();
    for _ in 0..be {
        let _ = p.varint().unwrap();
        let _ = p.varint().unwrap();
        let n = p.varint().unwrap() as usize;
        p.bytes(n).unwrap();
    }
    &body[body.len() - p.remaining()..]
}

#[test]
fn light_encoding_matches_vanilla_semantically() {
    let Some(capture) = repo_path("captures/vanilla-flat-chunks.jsonl") else {
        eprintln!("skipping: no flat-world capture in captures/");
        return;
    };
    let Some(reports) = repo_path("cache/data-generator/reports") else {
        eprintln!("skipping: no data-generator reports in cache/");
        return;
    };
    let registry = DataRegistry::load(&reports).expect("reports load");
    let blocks = mc_world::generator::GeneratorBlocks::resolve(&registry).expect("blocks");

    // The captured world is the classic flat preset in chunk (0,0).
    let mut chunk = mc_world::chunk::Chunk::empty(0, 0, blocks.air, blocks.biome_plains, 64);
    let bottom = &mut chunk.sections[0];
    for y in 0..16usize {
        let state = match y {
            0 => blocks.bedrock,
            1 | 2 => blocks.dirt,
            3 => blocks.grass_block,
            _ => blocks.air,
        };
        for i in 0..256 {
            bottom.states.set(y * 256 + i, state);
        }
    }
    chunk.recompute_all_surfaces();
    let ours = mc_world::light::encode_light(&chunk);

    let raw = std::fs::read_to_string(&capture).expect("capture");
    let mut hex = String::new();
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() == Some("play") && v["id"].as_i64() == Some(0x2E) {
            hex = v["hex"].as_str().unwrap_or_default().to_string();
            break;
        }
    }
    let body: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    let vanilla = capture_light_payload(&body);

    let sections = mc_world::light::LIGHT_SECTION_COUNT;
    let (vsky, vblock) = decode_light_voxels(vanilla, sections);
    let (osky, oblock) = decode_light_voxels(&ours, sections);
    assert_eq!(osky, vsky, "sky light matches vanilla voxel-for-voxel");
    assert_eq!(
        oblock, vblock,
        "block light matches vanilla voxel-for-voxel"
    );
}

#[test]
fn void_chunk_light_is_six_zero_bytes() {
    // Vanilla's void capture sends exactly 6 zero bytes; the old 7-byte
    // placeholder crashed the client with "1 bytes extra".
    let chunk = mc_world::chunk::Chunk::empty(0, 0, 0, 59, 64);
    assert_eq!(mc_world::light::encode_light(&chunk), vec![0u8; 6]);
}
