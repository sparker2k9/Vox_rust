//! Dev tool: brute-forces the heightmap encoding of a captured chunk
//! packet (uniform flat-world heightmaps make the encoding detectable).
//!
//! Usage: hm_brute <capture.jsonl>

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().expect("usage: hm_brute <capture.jsonl>");
    let raw = std::fs::read_to_string(path).expect("capture");
    let mut chunk_hex = String::new();
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() == Some("play") && v["id"].as_i64() == Some(0x2E) {
            chunk_hex = v["hex"].as_str().unwrap_or_default().to_string();
            let cx = &chunk_hex[2..4];
            let cz = &chunk_hex[4..6];
            println!(
                "chunk cx={}, cz={}",
                u8::from_str_radix(cx, 16).unwrap(),
                u8::from_str_radix(cz, 16).unwrap()
            );
            break;
        }
    }
    let bytes: Vec<u8> = (0..chunk_hex.len() / 2)
        .map(|i| u8::from_str_radix(&chunk_hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();

    for bits in [8u8, 9, 10, 11, 12] {
        for stride in 32..=40usize {
            for start in 2..=20usize {
                for be in [true, false] {
                    if start + stride * 8 > bytes.len() {
                        continue;
                    }
                    let per_long = 64 / bits as usize;
                    let mut vals = Vec::new();
                    for l in 0..stride {
                        let off = start + l * 8;
                        let v = read_u64(&bytes, off, be);
                        for e in 0..per_long {
                            let shift = if be {
                                64 - bits as usize - e * bits as usize
                            } else {
                                e * bits as usize
                            };
                            if shift >= 64 {
                                continue;
                            }
                            vals.push(((v >> shift) & ((1u64 << bits) - 1)) as i64);
                        }
                    }
                    let first = vals[0];
                    let uniform = vals.iter().all(|&v| v == first);
                    let preview: Vec<String> = vals.iter().take(8).map(|v| v.to_string()).collect();
                    println!(
                        "bits={bits} stride={stride} start={start} be={be} uniform={uniform} first={first} count={} vals={preview:?}",
                        vals.len()
                    );
                }
            }
        }
    }
}

fn read_u64(bytes: &[u8], off: usize, be: bool) -> u64 {
    let mut v = 0u64;
    if be {
        for i in 0..8 {
            v = (v << 8) | u64::from(bytes[off + i]);
        }
    } else {
        for i in 0..8 {
            v |= u64::from(bytes[off + i]) << (8 * i);
        }
    }
    v
}
