//! Integration tests: the real login â†’ configuration â†’ play flow, from
//! Login Start to standing in the void world, including keep-alive
//! validation and disconnect handling.

use horizon_tests::{test_context, TestClient};
use mc_core::uuid::Uuid;
use mc_protocol::cursor::PacketCursor;
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use mc_protocol::play::{PlayLogin, PlayerPositionSync};

fn handshake_for(protocol: i32) -> Handshake {
    Handshake {
        protocol_version: protocol,
        server_address: "127.0.0.1".to_string(),
        server_port: 25_565,
        next_state: NextState::Login,
    }
}

/// Walks one client through login and configuration up to (and
/// including) the play Login packet. Returns the decoded play Login.
async fn login_and_configure(client: &mut TestClient, name: &str, view_distance: i32) -> PlayLogin {
    client
        .send(0x00, &handshake_for(777).encode_body())
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string(name);
    start.bytes(&Uuid::offline_player_uuid(name).as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");

    // Set Compression, then Login Success.
    let compression = client.read_frame().await.expect("compression");
    assert_eq!(compression.id, lid::SET_COMPRESSION);
    let mut c = PacketCursor::new(&compression.body);
    let threshold = c.varint().expect("threshold");
    client.set_compression(threshold);

    let success = client.read_frame().await.expect("login success");
    assert_eq!(success.id, lid::LOGIN_SUCCESS);
    let mut c = PacketCursor::new(&success.body);
    let uuid_bytes: [u8; 16] = c.bytes(16).unwrap().try_into().unwrap();
    assert_eq!(
        Uuid::from_bytes(uuid_bytes),
        Uuid::offline_player_uuid(name)
    );
    let server_name = c.string().unwrap();
    assert_eq!(server_name, name);

    client
        .send(lid::LOGIN_ACKNOWLEDGED, &[])
        .await
        .expect("ack");

    // Configuration: Select Known Packs (from the marker) first.
    let known_packs = client.read_frame().await.expect("select known packs");
    assert_eq!(known_packs.id, cid::SELECT_KNOWN_PACKS);
    // Reply with an empty known-packs list (full registry data follows).
    let mut reply = mc_protocol::cursor::PacketWriter::new();
    reply.varint(0);
    client
        .send(cid::KNOWN_PACKS, &reply.finish())
        .await
        .expect("known packs");

    // Registry Data + Update Tags replay, then Finish Configuration.
    let registry = client.read_frame().await.expect("registry data");
    assert_eq!(registry.id, cid::REGISTRY_DATA);
    let tags = client.read_frame().await.expect("update tags");
    assert_eq!(tags.id, cid::UPDATE_TAGS);
    let finish = client.read_frame().await.expect("finish config");
    assert_eq!(finish.id, cid::FINISH_CONFIGURATION);
    client
        .send(cid::ACKNOWLEDGE_FINISH, &[])
        .await
        .expect("ack finish");

    // Play: Login packet with the configured view distance.
    let login = client.read_frame().await.expect("play login");
    assert_eq!(login.id, pid::LOGIN);
    let play_login = PlayLogin::decode(PacketCursor::new(&login.body)).unwrap();
    assert_eq!(play_login.view_distance, view_distance);
    assert_eq!(play_login.game_mode, 1);
    play_login
}

/// Parses a `level_chunk_with_light` body and asserts it is consumed
/// exactly — no missing or trailing bytes. The trailing-byte case is the
/// exact bug that crashed the real client (`1 bytes extra` in
/// `ClientboundLevelChunkWithLightPacket`), so this guards the light
/// encoding shape end to end.
fn assert_chunk_packet_consumed(body: &[u8]) {
    let mut p = PacketCursor::new(body);
    let _cx = p.i32().expect("chunk x");
    let _cz = p.i32().expect("chunk z");
    let heightmaps = p.varint().expect("heightmap count");
    for _ in 0..heightmaps {
        let _kind = p.varint().expect("heightmap kind");
        let longs = p.varint().expect("heightmap length") as usize;
        for _ in 0..longs {
            let _ = p.u64().expect("heightmap long");
        }
    }
    let data_len = p.varint().expect("data length") as usize;
    p.bytes(data_len).expect("chunk data");
    let block_entities = p.varint().expect("block entity count");
    for _ in 0..block_entities {
        let _ = p.varint().expect("packed xz");
        let _ = p.varint().expect("block entity type");
        let n = p.varint().expect("block entity nbt length") as usize;
        p.bytes(n).expect("block entity nbt");
    }

    // Light: 4 BitSets (VarInt byte length + raw bits), then two arrays.
    let mut masks = Vec::new();
    for _ in 0..4 {
        let n = p.varint().expect("mask length") as usize;
        let raw = p.bytes(n).expect("mask bytes");
        masks.push(
            (0..n * 8)
                .filter(|i| raw[i / 8] >> (i % 8) & 1 == 1)
                .collect::<Vec<_>>(),
        );
    }
    for mask_index in [0usize, 1] {
        let count = p.varint().expect("light array count") as usize;
        assert_eq!(
            count,
            masks[mask_index].len(),
            "one array per set bit in the update mask"
        );
        for _ in 0..count {
            let n = p.varint().expect("light array length") as usize;
            assert_eq!(n, 2048, "light arrays are 4096 nibbles");
            p.bytes(n).expect("light array");
        }
    }
    assert_eq!(p.remaining(), 0, "no trailing bytes after light data");
}

#[tokio::test(flavor = "multi_thread")]
async fn full_login_to_spawn_with_keep_alive() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    let _play_login = login_and_configure(&mut client, "Steve", 3).await;

    // Difficulty, abilities from the pre-position replay.
    let difficulty = client.read_frame().await.expect("difficulty");
    assert_eq!(difficulty.id, pid::CHANGE_DIFFICULTY);
    let abilities = client.read_frame().await.expect("abilities");
    assert_eq!(abilities.id, pid::PLAYER_ABILITIES);
    assert_eq!(abilities.body[0], 0x0D); // creative flags

    // Spawn teleport with the captured values; 26.3 echo confirmation.
    let sync = client.read_frame().await.expect("position sync");
    assert_eq!(sync.id, pid::PLAYER_POSITION);
    let sync = PlayerPositionSync::decode(PacketCursor::new(&sync.body)).unwrap();
    assert_eq!(sync.teleport_id, 1);
    assert_eq!(sync.x, 8.5);
    assert_eq!(sync.y, -64.0);

    let mut confirm = mc_protocol::cursor::PacketWriter::new();
    confirm
        .varint(sync.teleport_id)
        .f64(sync.x)
        .f64(sync.y)
        .f64(sync.z)
        .f32(sync.yaw)
        .f32(sync.pitch);
    client
        .send(pid::CONFIRM_TELEPORTATION, &confirm.finish())
        .await
        .expect("teleport confirm");
    // The vanilla client follows with its position and ticks.
    let mut pos_rot = mc_protocol::cursor::PacketWriter::new();
    pos_rot
        .f64(sync.x)
        .f64(sync.y)
        .f64(sync.z)
        .f32(sync.yaw)
        .f32(sync.pitch)
        .u8(0x01);
    client
        .send(pid::SET_POSITION_ROTATION, &pos_rot.finish())
        .await
        .expect("position");
    client
        .send(pid::PLAYER_LOADED, &[])
        .await
        .expect("player loaded");

    // Post-position replay: game event 13 (waiting for chunks) and the
    // center chunk.
    let game_event = client.read_frame().await.expect("game event");
    assert_eq!(game_event.id, pid::GAME_EVENT);
    assert_eq!(game_event.body[0], 13);
    let center = client.read_frame().await.expect("center chunk");
    assert_eq!(center.id, pid::SET_CENTER_CHUNK);

    // Keep-alive arrives on the short test interval; the reply is
    // validated by the server. The initial chunk burst (batch framing,
    // level chunks, default spawn) is interleaved, so drain until the
    // keep-alive, validating the batch framing, the default spawn packet
    // and every chunk packet boundary on the way.
    let mut chunks_seen = 0u32;
    let mut batch_open = false;
    let mut batch_chunks = 0i32;
    let mut spawn_seen = false;
    let keep_alive = loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::KEEP_ALIVE {
            break frame;
        }
        match frame.id {
            pid::SET_DEFAULT_SPAWN => {
                // LevelData.RespawnData: dimension string, packed BlockPos,
                // yaw, pitch. Sending only the position crashed the client.
                let mut c = PacketCursor::new(&frame.body);
                let dimension = c.string().expect("dimension");
                assert_eq!(dimension, "minecraft:overworld");
                let _packed = c.i64().expect("packed block pos");
                let _yaw = c.f32().expect("yaw");
                let _pitch = c.f32().expect("pitch");
                assert_eq!(c.remaining(), 0, "spawn packet fully consumed");
                spawn_seen = true;
            }
            pid::LEVEL_CHUNK_WITH_LIGHT => {
                assert!(batch_open, "every chunk arrives inside a batch");
                assert_chunk_packet_consumed(&frame.body);
                batch_chunks += 1;
                chunks_seen += 1;
            }
            pid::CHUNK_BATCH_START => {
                assert_eq!(frame.body.len(), 0, "batch start has an empty body");
                assert!(!batch_open, "batches do not nest");
                batch_open = true;
                batch_chunks = 0;
            }
            pid::CHUNK_BATCH_FINISHED => {
                // The body is a VarInt batch size; an empty body is the
                // bug that crashed the real client.
                let mut c = PacketCursor::new(&frame.body);
                let size = c.varint().expect("batch size varint");
                assert_eq!(c.remaining(), 0, "batch finished body is one VarInt");
                assert_eq!(size, batch_chunks, "batch size matches chunks sent");
                assert!(size > 0, "batches are non-empty");
                batch_open = false;
                batch_chunks = 0;
            }
            _ => {}
        }
    };
    assert!(chunks_seen > 0, "the spawn burst includes chunk packets");
    assert!(spawn_seen, "the default spawn position is sent");
    assert!(!batch_open, "the last batch is closed");
    assert_eq!(
        batch_chunks, 0,
        "no chunks are left outside a completed batch"
    );
    client
        .send(pid::KEEP_ALIVE_REPLY, &keep_alive.body)
        .await
        .expect("keep alive reply");

    // Second keep-alive round trip, then a clean disconnect.
    let keep_alive = loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::KEEP_ALIVE {
            break frame;
        }
    };
    client
        .send(pid::KEEP_ALIVE_REPLY, &keep_alive.body)
        .await
        .expect("keep alive reply 2");

    drop(client);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_alive_timeout_kicks_the_client() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("debug"))
        .with_test_writer()
        .try_init();
    // Vanilla only disconnects when no valid keep-alive reply arrives
    // within the timeout; the test client never replies.
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    let _ = login_and_configure(&mut client, "Alex", 3).await;
    // Drain until the position sync, then confirm it (like the real
    // client) so the server proceeds to the keep-alive phase.
    let sync = loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::PLAYER_POSITION {
            break PlayerPositionSync::decode(PacketCursor::new(&frame.body)).unwrap();
        }
    };
    let mut confirm = mc_protocol::cursor::PacketWriter::new();
    confirm
        .varint(sync.teleport_id)
        .f64(sync.x)
        .f64(sync.y)
        .f64(sync.z)
        .f32(sync.yaw)
        .f32(sync.pitch);
    client
        .send(pid::CONFIRM_TELEPORTATION, &confirm.finish())
        .await
        .expect("teleport confirm");
    // Stay silent through the post replay, then the server must kick us
    // with a play Disconnect after the keep-alive timeout (vanilla only
    // disconnects on the timeout, never on silence before it).
    let kick = loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::DISCONNECT {
            break frame;
        }
    };
    let text = mc_protocol::configuration::disconnect::decode_reason(&kick.body);
    assert!(text.unwrap().contains("keep alive"));

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn teleport_id_mismatch_kicks_the_client() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    let _ = login_and_configure(&mut client, "Notch", 3).await;
    // Drain until the position sync.
    loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::PLAYER_POSITION {
            break;
        }
    }
    // Confirm the wrong teleport id.
    let mut confirm = mc_protocol::cursor::PacketWriter::new();
    confirm
        .varint(999)
        .f64(0.0)
        .f64(0.0)
        .f64(0.0)
        .f32(0.0)
        .f32(0.0);
    client
        .send(pid::CONFIRM_TELEPORTATION, &confirm.finish())
        .await
        .expect("bad confirm");
    let kick = client.read_frame().await.expect("disconnect");
    assert_eq!(kick.id, pid::DISCONNECT);

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn online_mode_rejects_with_clear_message() {
    let mut settings = horizon_tests::fast_test_settings();
    settings.online_mode = true;
    let server = mc_server::spawn(horizon_tests::test_context_from(settings, 777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777).encode_body())
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string("Steve");
    start.bytes(&Uuid::offline_player_uuid("Steve").as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");

    let kick = client.read_frame().await.expect("login disconnect");
    assert_eq!(kick.id, lid::DISCONNECT);
    // Login-state disconnects are JSON text components.
    let mut c = PacketCursor::new(&kick.body);
    let json = c.string().unwrap();
    assert!(json.contains("online mode"), "unexpected reason: {json}");

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_player_name_is_rejected() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777).encode_body())
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string("bad name!");
    start.bytes(&Uuid::offline_player_uuid("bad name!").as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");

    let kick = client.read_frame().await.expect("login disconnect");
    assert_eq!(kick.id, lid::DISCONNECT);

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn multiple_players_join_independently() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut handles = Vec::new();
    for i in 0..4 {
        let addr =
            std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), server.addr.port());
        let name = format!("Player{i}");
        handles.push(tokio::spawn(async move {
            let mut client = TestClient::connect_addr(addr).await.expect("connect");
            let play_login = login_and_configure(&mut client, &name, 3).await;
            assert_eq!(play_login.entity_id, 1);
            // Confirm the teleport so the server reaches steady state.
            let sync = loop {
                let frame = client.read_frame().await.expect("packet");
                if frame.id == pid::PLAYER_POSITION {
                    break PlayerPositionSync::decode(PacketCursor::new(&frame.body)).unwrap();
                }
            };
            let mut confirm = mc_protocol::cursor::PacketWriter::new();
            confirm
                .varint(sync.teleport_id)
                .f64(sync.x)
                .f64(sync.y)
                .f64(sync.z)
                .f32(sync.yaw)
                .f32(sync.pitch);
            client
                .send(pid::CONFIRM_TELEPORTATION, &confirm.finish())
                .await
                .expect("teleport confirm");
            // Each player independently receives the waiting-for-chunks
            // game event.
            loop {
                let frame = client.read_frame().await.expect("packet");
                if frame.id == pid::GAME_EVENT {
                    assert_eq!(frame.body[0], 13);
                    break;
                }
            }
        }));
    }
    for handle in handles {
        handle.await.expect("player task");
    }
    server.shutdown().await;
}
