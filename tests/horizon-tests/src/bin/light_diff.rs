//! Dev tool: compare the *semantic* light of a captured vanilla Level
//! Chunk packet against `mc_world::light::encode_light`.
//!
//! Byte equality is not a valid invariant: vanilla's choice between an
//! explicit array and the empty/implicit mask depends on its internal
//! lighting cache, so two vanilla chunks of the same world can encode the
//! same lighting differently. This tool decodes both encodings into
//! per-voxel 0–15 values and compares those.
//!
//! Usage: `light_diff <capture.jsonl> [index]`

use mc_data::DataRegistry;
use mc_world::chunk::{Chunk, MIN_SECTION};
use mc_world::generator::GeneratorBlocks;
use mc_world::light::{encode_light, LAYER_BYTES, LIGHT_SECTION_COUNT, MIN_LIGHT_SECTION};

fn rv(buf: &[u8], pos: &mut usize) -> i32 {
    let mut result = 0i32;
    let mut shift = 0;
    loop {
        let b = buf[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as i32) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    result
}

/// Decodes a light payload into `(sky, block)` voxel values, indexed by
/// light section.
fn decode_light(light: &[u8], sections: usize) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut pos = 0usize;
    let mut masks = Vec::new();
    for _ in 0..4 {
        let n = rv(light, &mut pos) as usize;
        let raw = &light[pos..pos + n];
        pos += n;
        let bits: Vec<usize> = (0..n * 8)
            .filter(|i| raw[i / 8] >> (i % 8) & 1 == 1)
            .collect();
        masks.push(bits);
    }
    let mut result = Vec::new();
    for (layer_index, default) in [(0usize, 15u8), (1, 0)] {
        // Sections with explicit arrays get them; empty-mask sections are
        // all `default`... no: empty mask means all zero. Untouched
        // sections keep the engine default.
        let mut layers: Vec<Option<Vec<u8>>> = vec![None; sections];
        let mut arrays = Vec::new();
        let count = rv(light, &mut pos) as usize;
        for _ in 0..count {
            let n = rv(light, &mut pos) as usize;
            arrays.push(light[pos..pos + n].to_vec());
            pos += n;
        }
        for (i, &section) in masks[layer_index].iter().enumerate() {
            layers[section] = Some(arrays[i].clone());
        }
        for &section in &masks[layer_index + 2] {
            layers[section] = Some(vec![0u8; LAYER_BYTES]);
        }
        let decoded = layers
            .into_iter()
            .map(|layer| match layer {
                Some(bytes) => {
                    let mut values = vec![0u8; 4096];
                    for (i, v) in values.iter_mut().enumerate() {
                        let byte = bytes[i / 2];
                        *v = if i % 2 == 0 { byte & 15 } else { byte >> 4 };
                    }
                    values
                }
                None => vec![default; 4096],
            })
            .collect();
        result.push(decoded);
    }
    (result.remove(0), result.remove(0))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: light_diff <capture.jsonl> [index]");
    let index: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let raw = std::fs::read_to_string(path).expect("capture");
    let mut target = index;
    let mut hex = String::new();
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() == Some("play") && v["id"].as_i64() == Some(0x2E) {
            if target == 0 {
                hex = v["hex"].as_str().unwrap_or_default().to_string();
                break;
            }
            target -= 1;
        }
    }
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();

    let mut p = 0usize;
    let _id = rv(&bytes, &mut p);
    let _cx = i32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
    p += 4;
    let _cz = i32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
    p += 4;
    let hm = rv(&bytes, &mut p) as usize;
    for _ in 0..hm {
        let _t = rv(&bytes, &mut p);
        let n = rv(&bytes, &mut p) as usize;
        p += n * 8;
    }
    let dlen = rv(&bytes, &mut p) as usize;
    p += dlen;
    let be = rv(&bytes, &mut p) as usize;
    for _ in 0..be {
        let _ = rv(&bytes, &mut p);
        let _ = rv(&bytes, &mut p);
        let n = rv(&bytes, &mut p) as usize;
        p += n;
    }
    let vanilla = &bytes[p..];

    // Build the same chunk with our generator.
    let reports =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cache/data-generator/reports");
    if !reports.exists() {
        eprintln!("skipping: no data-generator reports in cache/");
        return;
    }
    let registry = DataRegistry::load(&reports).expect("reports load");
    let blocks = GeneratorBlocks::resolve(&registry).expect("blocks resolve");
    let mut chunk = Chunk::empty(0, 0, blocks.air, blocks.biome_plains, 64);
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
        if state != blocks.air {
            bottom.block_count += 256;
        }
    }
    chunk.recompute_all_surfaces();
    let ours = encode_light(&chunk);

    let (vsky, vblock) = decode_light(vanilla, LIGHT_SECTION_COUNT);
    let (osky, oblock) = decode_light(&ours, LIGHT_SECTION_COUNT);
    let mut diffs = 0usize;
    for s in 0..LIGHT_SECTION_COUNT {
        for i in 0..4096usize {
            if vsky[s][i] != osky[s][i] {
                if diffs < 5 {
                    let y = (MIN_LIGHT_SECTION + s as i32) * 16 + (i / 256) as i32;
                    println!(
                        "sky diff section {s} y={y} voxel {i}: vanilla {} ours {}",
                        vsky[s][i], osky[s][i]
                    );
                }
                diffs += 1;
            }
        }
    }
    let block_diffs: usize = (0..LIGHT_SECTION_COUNT)
        .map(|s| (0..4096).filter(|&i| vblock[s][i] != oblock[s][i]).count())
        .sum();
    println!(
        "vanilla {} bytes, ours {} bytes; sky voxel diffs {diffs}, block voxel diffs {block_diffs}",
        vanilla.len(),
        ours.len()
    );
    if diffs == 0 && block_diffs == 0 {
        println!("SEMANTIC MATCH");
    }
    let _ = MIN_SECTION;
}
