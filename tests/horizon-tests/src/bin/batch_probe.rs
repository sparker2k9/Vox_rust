//! Dev tool: connect to a running Horizon server as a client, complete the
//! login/configuration handshake, and dump the chunk-batch framing that
//! arrives in play state.
//!
//! Usage: `batch_probe [host] [port] [name]`

use horizon_tests::TestClient;
use mc_core::uuid::Uuid;
use mc_protocol::cursor::{PacketCursor, PacketWriter};
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let host = args.first().cloned().unwrap_or_else(|| "127.0.0.1".into());
    let port: u16 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(25565);
    let name = args.get(2).cloned().unwrap_or_else(|| "Probe".into());

    let addr = format!("{host}:{port}");
    let addr: std::net::SocketAddr = tokio::net::lookup_host(&addr)
        .await?
        .next()
        .expect("resolve host");
    let mut client = TestClient::connect_addr(addr).await?;
    client
        .send(
            0x00,
            &Handshake {
                protocol_version: 777,
                server_address: host.clone(),
                server_port: port,
                next_state: NextState::Login,
            }
            .encode_body(),
        )
        .await?;
    let mut start = PacketWriter::new();
    start.string(&name);
    start.bytes(&Uuid::offline_player_uuid(&name).as_bytes());
    client.send(lid::LOGIN_START, &start.finish()).await?;
    let compression = client.read_frame().await?;
    let mut c = PacketCursor::new(&compression.body);
    let threshold = c.varint().unwrap();
    client.set_compression(threshold);
    let _success = client.read_frame().await?;
    client.send(lid::LOGIN_ACKNOWLEDGED, &[]).await?;

    // Configuration: replay-skip by acking known packs and finishing.
    loop {
        let frame = client.read_frame().await?;
        match frame.id {
            cid::SELECT_KNOWN_PACKS => {
                let mut w = PacketWriter::new();
                w.varint(0);
                client.send(cid::KNOWN_PACKS, &w.finish()).await?;
            }
            cid::FINISH_CONFIGURATION => {
                client.send(cid::ACKNOWLEDGE_FINISH, &[]).await?;
                break;
            }
            _ => {}
        }
    }

    // Play: confirm the spawn teleport, then watch the batch framing.
    let mut chunks = 0;
    let mut batches = 0;
    let mut spawn_ok = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        let Ok(frame) = client.read_frame().await else {
            break;
        };
        match frame.id {
            pid::SET_DEFAULT_SPAWN => {
                let mut c = PacketCursor::new(&frame.body);
                let dimension = c.string()?;
                let packed = c.i64()?;
                let yaw = c.f32()?;
                let pitch = c.f32()?;
                let x = (packed >> 38) as i32;
                let y = (packed << 52 >> 52) as i32;
                let z = (packed << 26 >> 38) as i32;
                println!(
                    "spawn: dimension={dimension} pos=({x},{y},{z}) yaw={yaw} pitch={pitch} \
                     trailing={} (body {} bytes)",
                    c.remaining(),
                    frame.body.len()
                );
                assert_eq!(c.remaining(), 0, "spawn body fully consumed");
                assert_eq!(dimension, "minecraft:overworld");
                spawn_ok = true;
            }
            pid::PLAYER_POSITION => {
                let sync =
                    mc_protocol::play::PlayerPositionSync::decode(PacketCursor::new(&frame.body))
                        .expect("position sync");
                let mut ack = PacketWriter::new();
                ack.varint(sync.teleport_id)
                    .f64(sync.x)
                    .f64(sync.y)
                    .f64(sync.z)
                    .f32(sync.yaw)
                    .f32(sync.pitch);
                client
                    .send(pid::CONFIRM_TELEPORTATION, &ack.finish())
                    .await?;
            }
            pid::CHUNK_BATCH_START => {
                assert_eq!(frame.body.len(), 0, "batch start must be empty");
                batches += 1;
            }
            pid::CHUNK_BATCH_FINISHED => {
                let mut c = PacketCursor::new(&frame.body);
                let size = c.varint()?;
                println!(
                    "batch finished: size={size} trailing={} (body {} bytes)",
                    c.remaining(),
                    frame.body.len()
                );
                assert_eq!(c.remaining(), 0, "batch finished is one VarInt");
                assert_eq!(size as usize, chunks, "size equals chunks in batch");
                chunks = 0;
            }
            pid::LEVEL_CHUNK_WITH_LIGHT => chunks += 1,
            _ => {}
        }
    }
    println!("{batches} batches, {chunks} chunks left open, spawn_ok={spawn_ok}");
    Ok(())
}
