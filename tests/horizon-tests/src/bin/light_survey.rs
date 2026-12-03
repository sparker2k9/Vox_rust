//! Dev tool: summarize light masks for every Level Chunk packet in a
//! capture, to confirm vanilla's mask conventions per world type.
//!
//! 26.3 layout: BIT_SET x4 = VarInt byte-len + raw LE bits;
//! then VarInt count + (VarInt len + bytes) x2 (sky, block).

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
    for path in &args {
        let raw = std::fs::read_to_string(path).expect("capture");
        println!("== {path}");
        let mut index = 0usize;
        for line in raw.lines() {
            let v: serde_json::Value =
                serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
            if v["state"].as_str() != Some("play") || v["id"].as_i64() != Some(0x2E) {
                continue;
            }
            let hex = v["hex"].as_str().unwrap_or_default();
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
            let mut q = 0usize;
            let mut line = format!("chunk {index} ({cx},{cz}): ");
            for name in ["sky", "block", "emptySky", "emptyBlock"] {
                let n = rv(light, &mut q) as usize;
                let rawb = &light[q..q + n];
                q += n;
                let bits: Vec<usize> = (0..n * 8)
                    .filter(|i| rawb[i / 8] >> (i % 8) & 1 == 1)
                    .collect();
                line.push_str(&format!("{name}={bits:?} "));
            }
            let sc = rv(light, &mut q) as usize;
            let mut sky_summary = Vec::new();
            for _ in 0..sc {
                let n = rv(light, &mut q) as usize;
                let arr = &light[q..q + n];
                q += n;
                let ff = arr.iter().filter(|&&b| b == 0xff).count();
                let zero = arr.iter().filter(|&&b| b == 0x00).count();
                sky_summary.push(format!("[{n} ff={ff} z={zero}]"));
            }
            let bc = rv(light, &mut q) as usize;
            let mut block_summary = Vec::new();
            for _ in 0..bc {
                let n = rv(light, &mut q) as usize;
                q += n;
                block_summary.push(format!("[{n}]"));
            }
            line.push_str(&format!(
                "skyArrays={} {:?} blockArrays={} {:?} lightlen={} consumed={q}",
                sc,
                sky_summary,
                bc,
                block_summary,
                light.len()
            ));
            println!("{line}");
            index += 1;
            if index >= 6 {
                break;
            }
        }
    }
}
