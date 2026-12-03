//! Dev tool: dumps the NBT of a chunk inside an Anvil region file.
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
    // Header: 1024 location entries + 1024 timestamps, 4 bytes each.
    let index = (((cx & 31) as usize) + ((cz & 31) as usize) * 32) * 4;
    let entry = u32::from_be_bytes([data[index], data[index + 1], data[index + 2], data[index + 3]]);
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
            println!("{pad}{prefix}list of {:?} ({} entries)", tag, values.len());
            if depth >= max_depth || values.is_empty() {
                return;
            }
            // Print the first element only for big lists.
            let shown = values.len().min(2);
            for v in values.iter().take(shown) {
                print_value(&format!("[0..{shown}] "), v, depth + 1, max_depth);
            }
            if values.len() > shown {
                println!("{pad}  ... ({} more)", values.len() - shown);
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
