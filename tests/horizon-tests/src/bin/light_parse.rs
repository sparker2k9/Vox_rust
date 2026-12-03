//! Dev tool: dump the exact light section of a captured Level Chunk packet
//! with byte offsets, to pin down the 26.3 layout.
//!
//! 26.3 layout (from client jar bytecode):
//!   ClientboundLightUpdatePacketData.STREAM_CODEC =
//!     composite(BIT_SET x4, list(byteArray(2048)) x2)
//!   BIT_SET = FriendlyByteBuf.readByteArray -> BitSet.valueOf  (VarInt len + LE bits)
//!   list    = VarInt count + elements
//!   byteArray(2048) = VarInt length + raw bytes

use mc_protocol::cursor::PacketCursor;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: light_parse <capture.jsonl> [index]");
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
    let total = bytes.len();
    println!("packet total {total} bytes");

    let mut p = PacketCursor::new(&bytes);
    let _id = p.varint().unwrap();
    let cx = p.i32().unwrap();
    let cz = p.i32().unwrap();
    let hm = p.varint().unwrap();
    for _ in 0..hm {
        let _ty = p.varint().unwrap();
        let n = p.varint().unwrap() as usize;
        p.bytes(n * 8).unwrap();
    }
    let after_hm = total - p.remaining();
    let data_len = p.varint().unwrap() as usize;
    p.bytes(data_len).unwrap();
    let after_data = total - p.remaining();
    let be_count = p.varint().unwrap();
    let after_be = total - p.remaining();
    println!(
        "chunk ({cx},{cz}) hm={hm} after_hm={after_hm} data_len={data_len} \
         after_data={after_data} be={be_count} after_be={after_be}"
    );
    println!("light region = {} bytes", total - after_be);

    let light = &bytes[after_be..];
    let mut q = 0usize;

    let rv = |buf: &[u8], pos: &mut usize| -> i32 {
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
    };

    let mut masks: Vec<Vec<u64>> = Vec::new();
    for name in ["skyYMask", "blockYMask", "emptySkyYMask", "emptyBlockYMask"] {
        let n = rv(light, &mut q) as usize;
        let raw_bytes = &light[q..q + n];
        q += n;
        let mut longs = Vec::new();
        for chunk in raw_bytes.chunks(8) {
            let mut w = 0u64;
            for (k, &b) in chunk.iter().enumerate() {
                w |= (b as u64) << (k * 8);
            }
            longs.push(w);
        }
        let bits: Vec<usize> = (0..n * 8)
            .filter(|i| raw_bytes[i / 8] >> (i % 8) & 1 == 1)
            .collect();
        println!("  {name}: len={n} bits={bits:?} raw={raw_bytes:02x?}");
        masks.push(longs);
    }

    for name in ["skyUpdates", "blockUpdates"] {
        let count = rv(light, &mut q) as usize;
        println!("  {name}: {count} arrays");
        for a in 0..count {
            let n = rv(light, &mut q) as usize;
            let arr = &light[q..q + n];
            q += n;
            let ff = arr.iter().filter(|&&b| b == 0xff).count();
            let zero = arr.iter().filter(|&&b| b == 0x00).count();
            println!(
                "    [{a}] len={n} ff={ff} zero={zero} distinct={} first8={:02x?}",
                {
                    let mut d: Vec<u8> = arr.to_vec();
                    d.sort_unstable();
                    d.dedup();
                    d.len()
                },
                &arr[..8.min(arr.len())]
            );
        }
    }
    println!(
        "consumed {q} of {} bytes (remaining {})",
        light.len(),
        light.len() - q
    );
    let _ = masks;
}
