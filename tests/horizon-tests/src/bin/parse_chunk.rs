//! Dev tool: parses a captured Level Chunk packet per the 26.3 structure
//! and prints a field-by-field trace.
//!
//! Usage: parse_chunk <capture.jsonl> [index]

use mc_protocol::cursor::PacketCursor;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().expect("usage: parse_chunk <capture.jsonl>");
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
    println!("packet: {} bytes", bytes.len());

    let mut p = PacketCursor::new(&bytes);
    let _packet_id = p.varint().unwrap();
    let cx = p.i32().unwrap();
    let cz = p.i32().unwrap();
    println!("chunkX={cx} chunkZ={cz}");

    // Heightmaps: Prefixed Array of Heightmap { Type: VarInt enum, Data: Prefixed Array of Long }.
    let count = p.varint().unwrap();
    println!("heightmaps: count={count}");
    for i in 0..count {
        let ty = p.varint().unwrap();
        let longs = p.varint().unwrap();
        println!("  heightmap {i}: type={ty} longs={longs}");
        let mut first = Vec::new();
        for _ in 0..longs.min(3) {
            let v = p.i64().unwrap();
            first.push(format!("{v:016x}"));
        }
        println!("    first longs: {first:?}");
        // Skip the rest.
        for _ in 3..longs {
            let _ = p.i64().unwrap();
        }
    }

    // Data: Prefixed Array of Byte.
    let data_len = p.varint().unwrap();
    println!("data: {data_len} bytes");
    let data_start = bytes.len() - p.remaining();
    let data = &bytes[data_start..data_start + data_len as usize];

    // Sections bottom-up, 24 for the overworld.
    let mut pos = 0usize;
    for s in 0..24 {
        if pos + 4 > data.len() {
            println!("section {s}: out of data at {pos}");
            break;
        }
        let block_count = i16::from_be_bytes([data[pos], data[pos + 1]]);
        let fluid_count = i16::from_be_bytes([data[pos + 2], data[pos + 3]]);
        pos += 4;
        let bits = data[pos];
        pos += 1;
        if bits == 0 {
            let (value, used) = varint_at(data, pos);
            pos += used;
            println!("section {s}: blocks={block_count} fluids={fluid_count} single value={value}");
        } else {
            let (palette_len, used) = varint_at(data, pos);
            pos += used;
            let mut palette = Vec::new();
            for _ in 0..palette_len {
                let (v, used) = varint_at(data, pos);
                pos += used;
                palette.push(v);
            }
            let per_long = 64 / bits as usize;
            let longs = 4096usize.div_ceil(per_long);
            let bytes_needed = longs * 8;
            println!(
                "section {s}: blocks={block_count} fluids={fluid_count} bits={bits} palette={palette_len} {:?} longs={longs} bytes={bytes_needed}",
                palette.iter().take(4).collect::<Vec<_>>()
            );
            pos += bytes_needed;
        }
        // Biomes.
        let biome_bits = data[pos];
        pos += 1;
        if biome_bits == 0 {
            let (value, used) = varint_at(data, pos);
            pos += used;
            println!("  biomes: single value={value}");
        } else {
            let (palette_len, used) = varint_at(data, pos);
            pos += used;
            let mut palette = Vec::new();
            for _ in 0..palette_len {
                let (v, used) = varint_at(data, pos);
                pos += used;
                palette.push(v);
            }
            let per_long = 64 / biome_bits as usize;
            let longs = 64usize.div_ceil(per_long);
            println!("  biomes: bits={biome_bits} palette={palette_len} longs={longs}");
            pos += longs * 8;
        }
    }
    println!("sections consumed {pos} of {data_len}");

    // Block entities.
    let be_count = p.varint().unwrap();
    println!("block entities: {be_count}");

    // Light data: hex-dump for structural analysis.
    let remaining = p.remaining();
    println!("light region: {remaining} bytes");
    let light: Vec<u8> = p.bytes(remaining).unwrap().to_vec();
    for row in 0..remaining.div_ceil(16) {
        let slice = &light[row * 16..row * 16 + 16];
        let hex: Vec<String> = slice.iter().map(|b| format!("{b:02x}")).collect();
        println!("  +{:4}: {}", row * 16, hex.join(" "));
    }
}

fn varint_at(bytes: &[u8], pos: usize) -> (i32, usize) {
    let mut value = 0u32;
    for i in 0..5 {
        let b = *bytes.get(pos + i).expect("varint out of range");
        value |= u32::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return (value as i32, i + 1);
        }
    }
    panic!("varint too big");
}
