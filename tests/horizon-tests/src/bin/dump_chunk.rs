//! Dev tool: dumps the NBT of a chunk inside an Anvil region file,
//! including per-section data summaries for network codec correlation.
//!
//! Usage: dump_chunk <file.mca> <chunkX> <chunkZ> [--max-depth N]

use std::io::Read;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("usage: dump_chunk <file.mca> <chunkX> <chunkZ>");
        std::process::exit(2);
    }
    let path = &args[0];
    let cx: i32 = args[1].parse().expect("chunkX");
    let cz: i32 = args[2].parse().expect("chunkZ");
    let max_depth: usize = if args.len() > 3 {
        args[3].parse().expect("max depth")
    } else {
        6
    };

    let data = std::fs::read(path).expect("read mca");
    let index = (((cx & 31) as usize) + ((cz & 31) as usize) * 32) * 4;
    let entry = u32::from_be_bytes([
        data[index],
        data[index + 1],
        data[index + 2],
        data[index + 3],
    ]);
    let offset = ((entry >> 8) as usize) * 4096;
    let sectors = (entry & 0xFF) as usize;
    if offset == 0 || sectors == 0 {
        eprintln!("chunk not present in this region");
        std::process::exit(1);
    }
    let length = u32::from_be_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]) as usize;
    let compression = data[offset + 4];
    let payload = &data[offset + 5..offset + 4 + length];
    println!(
        "chunk ({cx},{cz}): offset={offset} sectors={sectors} length={length} compression={compression}"
    );

    let decoded = match compression {
        2 => {
            let mut out = Vec::new();
            let mut decoder = flate2::read::ZlibDecoder::new(payload);
            decoder.read_to_end(&mut out).expect("zlib");
            out
        }
        1 => {
            let mut out = Vec::new();
            let mut decoder = flate2::read::GzDecoder::new(payload);
            decoder.read_to_end(&mut out).expect("gzip");
            out
        }
        3 => payload.to_vec(),
        other => {
            eprintln!("unknown compression {other}");
            std::process::exit(1);
        }
    };
    println!("decompressed: {} bytes", decoded.len());

    let (_name, root) = mc_nbt::read_from(&mut std::io::Cursor::new(&decoded)).expect("nbt");
    print_value("", &root, 0, max_depth);

    // Per-section summary: layer contents and packed-data layout.
    let mc_nbt::Value::Compound(c) = &root else {
        return;
    };
    let Some(mc_nbt::Value::List { values, .. }) = c.get("sections") else {
        return;
    };
    for (si, section) in values.iter().enumerate() {
        let mc_nbt::Value::Compound(s) = section else {
            continue;
        };
        let y = s.get("Y").map(|v| format!("{v:?}")).unwrap_or_default();
        let block_count = s
            .get("block_count")
            .map(|v| format!("{v:?}"))
            .unwrap_or_else(|| "-".to_string());
        let mut line = format!("section[{si}] Y={y} block_count={block_count}");
        if let Some(mc_nbt::Value::Compound(bs)) = s.get("block_states") {
            if let Some(mc_nbt::Value::LongArray(d)) = bs.get("data") {
                let nonzero = d.iter().filter(|l| **l != 0).count();
                let first_nonzero = d.iter().position(|l| *l != 0);
                line.push_str(&format!(
                    "  data: longs={} nonzero={nonzero} first_nonzero={first_nonzero:?}",
                    d.len()
                ));
                // 4-bit entries per long (16 entries = one y-layer).
                for (li, l) in d.iter().enumerate() {
                    let v = u64::from_be_bytes(l.to_be_bytes());
                    let nibbles: Vec<u16> = (0..16)
                        .rev()
                        .map(|k| ((v >> (k * 4)) & 0xF) as u16)
                        .collect();
                    let mut dv = nibbles.clone();
                    dv.sort();
                    dv.dedup();
                    line.push_str(&format!(" L{li}={dv:?}"));
                }
            }
            if let Some(mc_nbt::Value::List { values: pal, .. }) = bs.get("palette") {
                let names: Vec<String> = pal
                    .iter()
                    .map(|p| match p {
                        mc_nbt::Value::String(s) => s.clone(),
                        mc_nbt::Value::Compound(cp) => cp
                            .iter()
                            .find(|(k, _)| *k == "Name")
                            .map(|(_, v)| match v {
                                mc_nbt::Value::String(s) => s.clone(),
                                _ => "?".to_string(),
                            })
                            .unwrap_or_default(),
                        _ => "?".to_string(),
                    })
                    .collect();
                line.push_str(&format!("  palette={names:?}"));
            }
        }
        if let Some(mc_nbt::Value::ByteArray(sl)) = s.get("SkyLight") {
            let hex: String = sl.iter().take(6).map(|x| format!("{x:02x}")).collect();
            line.push_str(&format!("  skylight[{}]: {hex}", sl.len()));
        }
        println!("{line}");
    }
}

fn print_value(prefix: &str, value: &mc_nbt::Value, depth: usize, max_depth: usize) {
    let pad = "  ".repeat(depth);
    match value {
        mc_nbt::Value::Compound(c) => {
            println!("{pad}{prefix}compound ({} entries)", c.len());
            if depth >= max_depth {
                println!("{pad}  ...");
                return;
            }
            for (name, v) in c.iter() {
                print_value(&format!("{name}: "), v, depth + 1, max_depth);
            }
        }
        mc_nbt::Value::List { tag, values } => {
            println!("{pad}{prefix}list of {tag:?} ({} entries)", values.len());
            if depth >= max_depth || values.is_empty() {
                return;
            }
            let shown = values.len().min(2);
            for v in values.iter().take(shown) {
                print_value(
                    &format!("[{}/{}] ", shown, values.len()),
                    v,
                    depth + 1,
                    max_depth,
                );
            }
        }
        mc_nbt::Value::ByteArray(b) => println!("{pad}{prefix}byte_array ({} bytes)", b.len()),
        mc_nbt::Value::IntArray(a) => println!("{pad}{prefix}int_array ({} ints)", a.len()),
        mc_nbt::Value::LongArray(a) => println!("{pad}{prefix}long_array ({} longs)", a.len()),
        mc_nbt::Value::String(s) => {
            let preview: String = s.chars().take(80).collect();
            println!("{pad}{prefix}string \"{preview}\"");
        }
        other => println!("{pad}{prefix}{other:?}"),
    }
}
