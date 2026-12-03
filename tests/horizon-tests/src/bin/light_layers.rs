//! Dev tool: per-Y-layer histogram of the sky/block light nibble arrays in
//! a captured Level Chunk packet. Used to reverse-engineer the exact
//! skylight values vanilla computes for the classic-flat preset.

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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().expect("usage: light_layers <capture> [index]");
    let index: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let raw = std::fs::read_to_string(path).expect("capture");
    let mut target = index;
    let mut found = None;
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() == Some("play") && v["id"].as_i64() == Some(0x2E) {
            if target == 0 {
                found = Some(v["hex"].as_str().unwrap_or_default().to_string());
                break;
            }
            target -= 1;
        }
    }
    let hex = found.expect("no such chunk packet");
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();

    let mut p = 0usize;
    let _id = rv(&bytes, &mut p);
    let cx = i32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
    p += 4;
    let cz = i32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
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
    let light = &bytes[p..];
    println!("chunk ({cx},{cz}) light {} bytes", light.len());

    let mut q = 0usize;
    let mut masks: Vec<Vec<usize>> = Vec::new();
    for _ in 0..4 {
        let n = rv(light, &mut q) as usize;
        let rawb = &light[q..q + n];
        q += n;
        let bits: Vec<usize> = (0..n * 8)
            .filter(|i| rawb[i / 8] >> (i % 8) & 1 == 1)
            .collect();
        masks.push(bits);
    }
    for (mi, layer_name) in ["SKY", "BLOCK"].iter().enumerate() {
        let count = rv(light, &mut q) as usize;
        println!("{layer_name}: mask {:?} -> {count} arrays", masks[mi]);
        let mut bit = masks[mi].iter().copied();
        for _ in 0..count {
            let n = rv(light, &mut q) as usize;
            let arr = &light[q..q + n];
            q += n;
            let section = bit.next().unwrap();
            let min_y = (section as i32 - 5) * 16;
            for ly in 0..16 {
                let mut hist = [0u32; 16];
                for z in 0..16 {
                    for x in 0..16 {
                        let idx = (ly * 256 + z * 16 + x) as usize;
                        let byte = arr[idx / 2];
                        let val = if idx.is_multiple_of(2) {
                            byte & 15
                        } else {
                            byte >> 4
                        };
                        hist[val as usize] += 1;
                    }
                }
                let nonzero: Vec<String> = (0..16)
                    .filter(|v| hist[*v] > 0)
                    .map(|v| format!("{v}x{}", hist[v]))
                    .collect();
                println!("  sec {section} y={} : {}", min_y + ly, nonzero.join(" "));
            }
        }
    }
    println!("consumed {q}/{}", light.len());
}
