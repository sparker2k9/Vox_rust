//! Conditional integration test: when the real vanilla capture cache
//! exists (cache/vanilla, generated from your own install), run the
//! scripted client through the server configured with it and assert the
//! full login → configuration → play sequence with the real packet
//! volumes.

use horizon_tests::TestClient;
use mc_core::uuid::Uuid;
use mc_protocol::cursor::PacketCursor;
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use mc_protocol::play::PlayLogin;
use mc_server::vanilla_cache::VanillaCache;
use mc_server::Settings;

fn real_cache_dir() -> Option<std::path::PathBuf> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cache/vanilla");
    if dir.join("meta.json").is_file() {
        Some(dir)
    } else {
        None
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn login_to_spawn_with_real_vanilla_cache() {
    let Some(cache_dir) = real_cache_dir() else {
        eprintln!(
            "skipping: no capture cache at cache/vanilla — generate it with tests/tools/run_capture.ps1"
        );
        return;
    };

    let settings = Settings {
        port: 0,
        motd: "real cache test".to_string(),
        cache_dir,
        ..Settings::default()
    };
    let cache = VanillaCache::load(&settings).expect("real cache loads");
    assert_eq!(cache.protocol, 777, "cache must be a 26.3 capture");

    let expected_protocol = cache.protocol;
    let registry = std::sync::Arc::new(
        mc_data::DataRegistry::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../cache/data-generator/reports"),
        )
        .unwrap_or_default(),
    );
    let world_config = mc_world::WorldConfig {
        root: std::env::temp_dir().join("horizon-real-cache-test-world"),
        generator: mc_world::generator::GeneratorKind::Void,
    };
    let world = mc_world::World::open(
        &world_config,
        std::sync::Arc::clone(&registry),
        expected_protocol,
    )
    .expect("world opens");
    let interaction = mc_world::tracking::Interaction {
        registry: std::sync::Arc::clone(&registry),
    };
    let context = std::sync::Arc::new(mc_server::connection::ServerContext {
        settings: settings.clone(),
        version: Some(mc_protocol::version::VersionInfo {
            name: settings.version_id.clone(),
            protocol: expected_protocol,
            release_time: None,
            source: std::path::PathBuf::from("cache"),
        }),
        cache,
        world,
        registry,
        interaction,
        updates: mc_server::connection::ServerContext::updates_channel(),
    });
    let server = mc_server::spawn(context).await.expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(
            0x00,
            &Handshake {
                protocol_version: expected_protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: 25_565,
                next_state: NextState::Login,
            }
            .encode_body(),
        )
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string("Steve");
    start.bytes(&Uuid::offline_player_uuid("Steve").as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");

    // Login: compression + success + acknowledged.
    let compression = client.read_frame().await.expect("compression");
    assert_eq!(compression.id, lid::SET_COMPRESSION);
    let threshold = PacketCursor::new(&compression.body).varint().unwrap();
    client.set_compression(threshold);
    let success = client.read_frame().await.expect("success");
    assert_eq!(success.id, lid::LOGIN_SUCCESS);
    client
        .send(lid::LOGIN_ACKNOWLEDGED, &[])
        .await
        .expect("ack");

    // Configuration: brand/feature flags first, then select known packs →
    // answer → registry volley → finish → ack. Count the registry
    // packets: the real capture carries the full vanilla registry set.
    let select = loop {
        let frame = client.read_frame().await.expect("config packet");
        match frame.id {
            cid::PLUGIN_MESSAGE | cid::FEATURE_FLAGS => {}
            cid::SELECT_KNOWN_PACKS => break frame,
            other => panic!("unexpected configuration packet 0x{other:02X}"),
        }
    };
    assert_eq!(select.id, cid::SELECT_KNOWN_PACKS);
    let mut reply = mc_protocol::cursor::PacketWriter::new();
    reply.varint(0);
    client
        .send(cid::KNOWN_PACKS, &reply.finish())
        .await
        .expect("known packs");

    let mut registry_packets = 0u32;
    let mut saw_tags = false;
    let finish = loop {
        let frame = client.read_frame().await.expect("config packet");
        match frame.id {
            cid::REGISTRY_DATA => registry_packets += 1,
            cid::UPDATE_TAGS => saw_tags = true,
            cid::FINISH_CONFIGURATION => break frame,
            other => panic!("unexpected configuration packet 0x{other:02X}"),
        }
    };
    eprintln!("real cache: {registry_packets} registry packets, tags={saw_tags}");
    assert!(
        registry_packets >= 20,
        "expected the full vanilla registry volley"
    );
    assert!(saw_tags, "update tags must follow the registries");
    assert_eq!(finish.id, cid::FINISH_CONFIGURATION);
    client
        .send(cid::ACKNOWLEDGE_FINISH, &[])
        .await
        .expect("ack finish");

    // Play: login packet, difficulty, abilities, then the spawn teleport
    // with the captured coordinates.
    let login = client.read_frame().await.expect("play login");
    assert_eq!(login.id, pid::LOGIN);
    let play_login = PlayLogin::decode(PacketCursor::new(&login.body)).unwrap();
    assert_eq!(play_login.dimension_names.len(), 3);
    assert!(play_login.is_flat, "captured world is a void superflat");

    let sync = loop {
        let frame = client.read_frame().await.expect("play packet");
        if frame.id == pid::PLAYER_POSITION {
            break mc_protocol::play::PlayerPositionSync::decode(PacketCursor::new(&frame.body))
                .unwrap();
        }
    };
    assert_eq!(sync.teleport_id, 1);
    assert!((sync.x - 8.5).abs() < 0.001, "captured spawn X");

    // Confirm and drain until the waiting-for-chunks game event.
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
    let game_event = loop {
        let frame = client.read_frame().await.expect("play packet");
        if frame.id == pid::GAME_EVENT {
            assert_eq!(frame.body[0], 13);
            break frame;
        }
    };
    let _ = game_event;

    // The real capture carries dozens of void chunks: count them until
    // the stream quiets down. A single slow read must not abort the drain,
    // so keep reading until the window closes.
    let mut chunks = 0u32;
    let drain_until = tokio::time::Instant::now() + std::time::Duration::from_millis(3000);
    while tokio::time::Instant::now() < drain_until {
        match tokio::time::timeout(std::time::Duration::from_millis(200), client.read_frame()).await
        {
            Ok(Ok(frame)) if frame.id == pid::LEVEL_CHUNK_WITH_LIGHT => chunks += 1,
            Ok(Ok(_)) => {}
            _ => {}
        }
    }
    eprintln!("real cache: {chunks} chunk packets replayed");
    assert!(chunks >= 25, "expected the captured void chunks to replay");

    server.shutdown().await;
}
