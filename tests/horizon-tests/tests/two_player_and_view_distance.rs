//! Two-connection integration test and chunk-set-vs-view-distance test.
//!
//! These run the *real* server (in process) and drive real protocol clients
//! over loopback TCP — no mocks of the state machine.
//!
//! 1. `block_break_by_one_player_updates_the_other`: two clients join, both
//!    reach the play steady state, one breaks a block, and the other receives
//!    the matching Block Update.
//! 2. `chunk_set_matches_view_distance`: a client that asked for view
//!    distance N receives exactly the (2N+1)^2 chunks in the square around
//!    the centre chunk — no more, no fewer.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use horizon_tests::{fast_test_settings, synthetic_cache, test_registry, TestClient};
use mc_core::uuid::Uuid;
use mc_protocol::cursor::{PacketCursor, PacketWriter};
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use mc_protocol::play::PlayerPositionSync;
use mc_server::connection::ServerContext;
use mc_world::generator::GeneratorKind;
use mc_world::{World, WorldConfig};

fn handshake_for(protocol: i32) -> Handshake {
    Handshake {
        protocol_version: protocol,
        server_address: "127.0.0.1".to_string(),
        server_port: 25_565,
        next_state: NextState::Login,
    }
}

/// A server context with a real (classic flat) world and long keep-alive
/// timeouts, so a test can set up both clients before either is timed out.
fn flat_context(view_distance: i32) -> Arc<ServerContext> {
    let mut settings = fast_test_settings();
    settings.view_distance = view_distance;
    // A short keep-alive interval doubles as a "steady state reached" signal:
    // the server only sends Keep Alive once a session is in the play loop.
    settings.keep_alive_interval = Duration::from_millis(100);
    settings.keep_alive_timeout = Duration::from_secs(5);

    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("horizon-flat-{}-{unique}", std::process::id()));

    let cache = synthetic_cache(777, view_distance);
    let registry = test_registry();
    let world = World::open(
        &WorldConfig {
            root,
            generator: GeneratorKind::ClassicFlat,
        },
        Arc::clone(&registry),
        777,
    )
    .expect("open flat world");
    let interaction = mc_world::tracking::Interaction {
        registry: Arc::clone(&registry),
    };
    Arc::new(ServerContext {
        settings,
        version: None,
        cache,
        world,
        registry,
        interaction,
        updates: ServerContext::updates_channel(),
    })
}

/// Drives login → configuration → play, confirms the spawn teleport, and
/// drains the initial chunk burst up to (and including) Set Default Spawn.
/// Returns the chunk coordinates received and the centre chunk.
async fn join_to_steady(
    client: &mut TestClient,
    name: &str,
    view_distance: i32,
) -> (BTreeSet<(i32, i32)>, (i32, i32)) {
    client
        .send(0x00, &handshake_for(777).encode_body())
        .await
        .expect("handshake");
    let mut start = PacketWriter::new();
    start.string(name);
    start.bytes(&Uuid::offline_player_uuid(name).as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");

    let compression = client.read_frame().await.expect("compression");
    assert_eq!(compression.id, lid::SET_COMPRESSION);
    let threshold = PacketCursor::new(&compression.body)
        .varint()
        .expect("threshold");
    client.set_compression(threshold);

    let success = client.read_frame().await.expect("login success");
    assert_eq!(success.id, lid::LOGIN_SUCCESS);
    client
        .send(lid::LOGIN_ACKNOWLEDGED, &[])
        .await
        .expect("login ack");

    let known_packs = client.read_frame().await.expect("select known packs");
    assert_eq!(known_packs.id, cid::SELECT_KNOWN_PACKS);
    let mut reply = PacketWriter::new();
    reply.varint(0);
    client
        .send(cid::KNOWN_PACKS, &reply.finish())
        .await
        .expect("known packs");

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

    let login = client.read_frame().await.expect("play login");
    assert_eq!(login.id, pid::LOGIN);
    let play_login = mc_protocol::play::PlayLogin::decode(PacketCursor::new(&login.body)).unwrap();
    assert_eq!(play_login.view_distance, view_distance);

    // Difficulty, abilities, then the spawn teleport.
    let difficulty = client.read_frame().await.expect("difficulty");
    assert_eq!(difficulty.id, pid::CHANGE_DIFFICULTY);
    let abilities = client.read_frame().await.expect("abilities");
    assert_eq!(abilities.id, pid::PLAYER_ABILITIES);
    let sync = loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::PLAYER_POSITION {
            break PlayerPositionSync::decode(PacketCursor::new(&frame.body)).unwrap();
        }
    };
    let mut confirm = PacketWriter::new();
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
    let mut pos_rot = PacketWriter::new();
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

    // Drain the post-position replay and the initial chunk burst.
    let mut chunks = BTreeSet::new();
    let mut center = (0, 0);
    loop {
        let frame = client.read_frame().await.expect("steady packet");
        match frame.id {
            pid::SET_CENTER_CHUNK => {
                let mut c = PacketCursor::new(&frame.body);
                center = (c.varint().unwrap(), c.varint().unwrap());
            }
            pid::LEVEL_CHUNK_WITH_LIGHT => {
                let mut c = PacketCursor::new(&frame.body);
                let cx = c.i32().unwrap();
                let cz = c.i32().unwrap();
                chunks.insert((cx, cz));
            }
            pid::SET_DEFAULT_SPAWN => break, // last packet of the join burst
            _ => {}
        }
    }
    (chunks, center)
}

fn dig_packet(x: i32, y: i32, z: i32, face: i32, sequence: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.varint(0); // status: started digging
    let packed =
        ((x as i64 & 0x3FF_FFFF) << 38) | ((z as i64 & 0x3FF_FFFF) << 12) | (y as i64 & 0xFFF);
    w.i64(packed).varint(face).varint(sequence);
    w.finish()
}

fn decode_block_update(body: &[u8]) -> (i32, i32, i32, i32) {
    let mut c = PacketCursor::new(body);
    let packed = c.i64().expect("packed pos");
    let x = (packed >> 38) as i32;
    let y = ((packed & 0xFFF) as i32) << 20 >> 20;
    let z = ((packed << 26) >> 38) as i32;
    let state = c.varint().expect("state");
    (x, y, z, state)
}

#[tokio::test(flavor = "multi_thread")]
async fn block_break_by_one_player_updates_the_other() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
        .with_test_writer()
        .try_init();
    let server = mc_server::spawn(flat_context(2))
        .await
        .expect("server binds");
    let addr =
        std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), server.addr.port());

    let mut a = TestClient::connect_addr(addr).await.expect("connect A");
    let (a_chunks, _a_center) = join_to_steady(&mut a, "Alice", 2).await;
    assert!(!a_chunks.is_empty(), "A received the spawn chunks");

    let mut b = TestClient::connect_addr(addr).await.expect("connect B");
    let (b_chunks, _b_center) = join_to_steady(&mut b, "Bob", 2).await;
    assert!(!b_chunks.is_empty(), "B received the spawn chunks");

    // The server sends Keep Alive only once a session is in the steady loop
    // (and therefore subscribed to block-change broadcasts). Wait for it so
    // Alice's break cannot race ahead of Bob's subscription.
    let keep_alive = loop {
        let frame = b.read_frame().await.expect("B keep alive");
        if frame.id == pid::KEEP_ALIVE {
            break frame;
        }
    };
    b.send(pid::KEEP_ALIVE_REPLY, &keep_alive.body)
        .await
        .expect("B keep alive reply");

    // Alice breaks the grass block at (4, -61, 5), within reach of spawn.
    let air = test_registry()
        .state_for("minecraft:air", &[])
        .expect("air id");
    a.send(pid::PLAYER_ACTION, &dig_packet(4, -61, 5, 1, 1))
        .await
        .expect("dig");

    // A's own connection is acknowledged (and may also see the update).
    let ack = loop {
        let frame = a.read_frame().await.expect("A packet");
        if frame.id == pid::BLOCK_CHANGED_ACK {
            break frame;
        }
    };
    assert_eq!(
        PacketCursor::new(&ack.body).varint().unwrap(),
        1,
        "ack sequence"
    );

    // Bob must see the block become air.
    let (x, y, z, state) = loop {
        let frame = b.read_frame().await.expect("B packet");
        if frame.id == pid::BLOCK_UPDATE {
            break decode_block_update(&frame.body);
        }
    };
    assert_eq!((x, y, z), (4, -61, 5), "the update is for the broken block");
    assert_eq!(state, air, "Bob sees the block as air");

    drop(a);
    drop(b);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chunk_set_matches_view_distance() {
    let server = mc_server::spawn(flat_context(2))
        .await
        .expect("server binds");
    let mut client = TestClient::connect(&server).await.expect("connect");
    let (chunks, center) = join_to_steady(&mut client, "Carol", 2).await;

    let radius = 2i32;
    let expected: BTreeSet<(i32, i32)> = {
        let mut set = BTreeSet::new();
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                set.insert((center.0 + dx, center.1 + dz));
            }
        }
        set
    };
    assert_eq!(
        chunks.len(),
        expected.len(),
        "the client received exactly (2r+1)^2 = {} chunks, got {}",
        expected.len(),
        chunks.len()
    );
    assert_eq!(
        chunks, expected,
        "the chunk set is the view-distance square"
    );

    drop(client);
    server.shutdown().await;
}
