//! Dev tool: decodes a captured Level Chunk With Light packet (26.3) and
//! prints its exact wire structure, for writing the encoder.
//!
//! Usage: decode_chunk <capture.jsonl> [index]

use mc_protocol::cursor::PacketCursor;

fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<i32> {
    let mut value = 0u32;
    for i in 0..5 {
        let b = *bytes.get(*pos)?;
        *pos += 1;
        value |= u32::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Some(value as i32);
        }
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: decode_chunk <capture.jsonl> [index]");
    let index: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);

    let raw = std::fs::read_to_string(path).expect("capture file");
    let mut chunk_packets: Vec<(i32, i32, String)> = Vec::new(); // (cx, cz, hex)
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() == Some("play") && v["id"].as_i64() == Some(0x2E) {
            let hex = v["hex"].as_str().unwrap_or_default().to_string();
            let bytes: Vec<u8> = (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
                .collect();
            let mut c = PacketCursor::new(&bytes[1..]); // skip id
            let cx = c.varint().unwrap();
            let cz = c.varint().unwrap();
            chunk_packets.push((cx, cz, hex));
        }
    }
    println!("chunk packets: {}", chunk_packets.len());
    let (cx, cz, hex) = chunk_packets.get(index).expect("no such chunk");
    println!("dumping chunk ({cx},{cz}), {} bytes", hex.len() / 2);

    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    let mut p = PacketCursor::new(&bytes);
    let mut pos = 0usize;
    let cx = p.varint().unwrap();
    let cz = p.varint().unwrap();
    println!("[{pos}] chunkX={cx} chunkZ={cz}");
    pos = bytes.len() - p.remaining();
    println!(
        "next 48 bytes: {}",
        bytes[pos..pos + 48]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    );

    // Heightmaps: network NBT compound.
    dump_heightmaps(&bytes[pos..]);
    // Skip the NBT by re-parsing: find where the data length varint is.
    // The NBT is a compound: parse and count consumed bytes.
    let consumed = skip_nbt(&bytes[pos..]);
    pos += consumed;

    // Data: VarInt byte array length + bytes.
    let data_len = read_varint(&bytes, &mut pos).unwrap();
    println!("[{pos}] data length = {data_len}");
    let data = &bytes[pos + 1..pos + 1 + data_len as usize];
    dump_section_data(data);
}

fn dump_heightmaps(bytes: &[u8]) {
    // Root compound (unnamed): 0x0A then entries of (type, name, payload).
    let mut p = PacketCursor::new(bytes);
    let tag = p.u8().unwrap();
    assert_eq!(tag, 0x0A, "heightmaps root must be a compound");
    println!("[heightmaps] compound:");
    loop {
        let t = p.u8().unwrap();
        if t == 0 {
            println!("  end");
            break;
        }
        let name_len = p.u16().unwrap();
        let mut name = vec![0u8; name_len as usize];
        std::io::Read::read_exact(&mut p, &mut name).unwrap();
        let name = String::from_utf8(name).unwrap();
        match t {
            12 => {
                let n = p.varint().unwrap() as usize;
                let mut longs = Vec::new();
                for _ in 0..n {
                    longs.push(p.i64().unwrap());
                }
                println!(
                    "  long_array '{name}': {} longs, first={:016x}",
                    longs.len(),
                    longs[0]
                );
            }
            other => panic!("unexpected heightmap tag {other} for {name}"),
        }
    }
}

/// Parses a named-root compound and returns the number of bytes consumed.
fn skip_nbt(bytes: &[u8]) -> usize {
    let mut p = PacketCursor::new(bytes);
    let tag = p.u8().unwrap();
    assert_eq!(tag, 0x0A);
    loop {
        let t = p.u8().unwrap();
        if t == 0 {
            return bytes.len() - p.remaining();
        }
        let name_len = p.u16().unwrap();
        let mut name = vec![0u8; name_len as usize];
        std::io::Read::read_exact(&mut p, &mut name).unwrap();
        skip_payload(t, &mut p);
    }
}

fn skip_payload(tag: u8, p: &mut PacketCursor) {
    match tag {
        1 => {
            p.u8().unwrap();
        }
        2 => {
            p.u16().unwrap();
        }
        3 | 5 => {
            p.u32().unwrap();
        }
        4 | 6 | 7 => {
            p.i64().unwrap();
        }
        8 => {
            let len = p.u16().unwrap() as usize;
            let _ = p.bytes(len).unwrap();
        }
        9 => {
            let elem = p.u8().unwrap();
            let len = p.i32().unwrap() as usize;
            for _ in 0..len {
                skip_payload(elem, p);
            }
        }
        10 => loop {
            let t = p.u8().unwrap();
            if t == 0 {
                break;
            }
            let name_len = p.u16().unwrap() as usize;
            let _ = p.bytes(name_len).unwrap();
            skip_payload(t, p);
        },
        11 => {
            let len = p.varint().unwrap() as usize;
            let _ = p.bytes(len * 4).unwrap();
        }
        12 => {
            let len = p.varint().unwrap() as usize;
            let _ = p.bytes(len * 8).unwrap();
        }
        other => panic!("cannot skip NBT tag {other}"),
    }
}

fn dump_section_data(data: &[u8]) {
    let mut pos = 0usize;
    let sections = 24; // overworld
    for s in 0..sections {
        // block_count short, fluid_count short (26.3).
        let block_count = i16::from_be_bytes([data[pos], data[pos + 1]]);
        let fluid_count = i16::from_be_bytes([data[pos + 2], data[pos + 3]]);
        pos += 4;
        // states container
        let bits = data[pos];
        pos += 1;
        let states_desc = if bits == 0 {
            let (value, used) = read_varint_at(data, pos);
            pos += used;
            format!("single value={value}")
        } else {
            let (palette_len, used) = read_varint_at(data, pos);
            pos += used;
            let mut palette = Vec::new();
            for _ in 0..palette_len {
                let (v, used) = read_varint_at(data, pos);
                pos += used;
                palette.push(v);
            }
            let per_long = 64 / bits as usize;
            let longs = 4096usize.div_ceil(per_long);
            let bytes = longs * 8;
            let data_slice = &data[pos..pos + bytes];
            pos += bytes;
            format!(
                "linear bits={bits} palette={:?} longs={longs} first={:016x}",
                palette,
                i64::from_be_bytes(data_slice[0..8].try_into().unwrap())
            )
        };
        // biomes container
        let biome_bits = data[pos];
        pos += 1;
        let biome_desc = if biome_bits == 0 {
            let (value, used) = read_varint_at(data, pos);
            pos += used;
            format!("single value={value}")
        } else {
            let (palette_len, used) = read_varint_at(data, pos);
            pos += used;
            let mut palette = Vec::new();
            for _ in 0..palette_len {
                let (v, used) = read_varint_at(data, pos);
                pos += used;
                palette.push(v);
            }
            let per_long = 64 / biome_bits as usize;
            let longs = 64usize.div_ceil(per_long);
            pos += longs * 8;
            format!("linear bits={biome_bits} palette={palette:?} longs={longs}")
        };
        println!(
            "section {s}: block_count={block_count} fluid_count={fluid_count} states: {states_desc} biomes: {biome_desc}"
        );
    }
    println!("section data consumed: {pos} of {}", data.len());
    // Light data follows.
    dump_light(&data[pos..]);
}

fn read_varint_at(bytes: &[u8], pos: usize) -> (i32, usize) {
    let mut value = 0u32;
    for i in 0..5 {
        let b = bytes[pos + i];
        value |= u32::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return (value as i32, i + 1);
        }
    }
    panic!("bad varint");
}

fn dump_light(bytes: &[u8]) {
    let mut p = PacketCursor::new(bytes);
    let mut pos = 0usize;
    let trust_edges = p.bool().unwrap();
    pos += 1;
    println!("light: trust_edges={trust_edges}");
    let mut masks = Vec::new();
    for name in ["skyYMask", "blockYMask", "emptySkyYMask", "emptyBlockYMask"] {
        let len = p.varint().unwrap() as usize;
        let mut longs = Vec::new();
        for _ in 0..len {
            longs.push(p.i64().unwrap());
        }
        println!("light: {name} mask = {longs:?}");
        masks.push(longs);
        pos += 1 + len * 8;
    }
    for name in ["sky", "block"] {
        let len = p.varint().unwrap() as usize;
        let mut total = 0usize;
        let mut arrays = Vec::new();
        for _ in 0..len {
            let arr_len = p.varint().unwrap() as usize;
            let mut arr = vec![0u8; arr_len];
            std::io::Read::read_exact(&mut p, &mut arr).unwrap();
            total += arr_len;
            arrays.push(arr_len);
        }
        println!("light: {name} arrays: count={len} arrays={arrays:?} total={total}");
        pos += 1 + total + len;
    }
    println!("light consumed {} of {}", pos, bytes.len());
}
