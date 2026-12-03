//! Dev tool: dump clientbound packet bodies by play-state id from a
//! capture, with hex and a best-effort decode of common shapes.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().expect("usage: packet_dump <capture> <id...>");
    let ids: Vec<i64> = args[1..]
        .iter()
        .filter_map(|v| {
            v.strip_prefix("0x")
                .and_then(|h| i64::from_str_radix(h, 16).ok())
                .or_else(|| v.parse().ok())
        })
        .collect();
    let raw = std::fs::read_to_string(path).expect("capture");
    for line in raw.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
        if v["state"].as_str() != Some("play") {
            continue;
        }
        let id = v["id"].as_i64().unwrap_or(-1);
        if !ids.contains(&id) {
            continue;
        }
        let hex = v["hex"].as_str().unwrap_or_default();
        let body = &hex[hex.len().min(hex_id_len(hex))..];
        println!("id={id:#04x} len={} hex={}", body.len() / 2, body);
    }
}

/// Length in hex chars of the leading VarInt packet id.
fn hex_id_len(hex: &str) -> usize {
    let mut pos = 0usize;
    loop {
        let byte = u8::from_str_radix(&hex[pos * 2..pos * 2 + 2], 16).unwrap_or(0);
        pos += 1;
        if byte & 0x80 == 0 {
            break;
        }
    }
    pos * 2
}
