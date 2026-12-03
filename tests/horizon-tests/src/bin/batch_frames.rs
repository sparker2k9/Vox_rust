//! Dev tool: show the vanilla chunk-batch framing around the level chunk
//! packets in a capture (ids 0x0B finished / 0x0C start, play state).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for path in &args {
        let raw = std::fs::read_to_string(path).expect("capture");
        println!("== {path}");
        let mut idx = 0usize;
        for line in raw.lines() {
            let v: serde_json::Value =
                serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
            if v["state"].as_str() != Some("play") {
                continue;
            }
            let id = v["id"].as_i64().unwrap_or(-1);
            if !matches!(id, 0x0B | 0x0C | 0x2E) {
                continue;
            }
            let hex = v["hex"].as_str().unwrap_or_default();
            let name = match id {
                0x0B => "BATCH_FINISHED",
                0x0C => "BATCH_START",
                0x2E => "CHUNK",
                _ => "?",
            };
            let detail = if id == 0x0B {
                let body = &hex[2..];
                let mut val = 0i32;
                let mut shift = 0;
                let mut pos = 0usize;
                let b0 = u8::from_str_radix(&body[0..2], 16).unwrap();
                loop {
                    let byte = u8::from_str_radix(&body[pos * 2..pos * 2 + 2], 16).unwrap();
                    val |= ((byte & 0x7f) as i32) << shift;
                    pos += 1;
                    if byte & 0x80 == 0 {
                        break;
                    }
                    shift += 7;
                }
                let _ = b0;
                format!(
                    " id={id:#04x} {name} body_len={} batchSize={val}",
                    body.len() / 2
                )
            } else {
                format!(" id={id:#04x} {name} body_len={}", hex.len() / 2 - 1)
            };
            println!("  [{idx}]{detail}");
            idx += 1;
            if idx > 40 {
                println!("  ...");
                return;
            }
        }
    }
}
