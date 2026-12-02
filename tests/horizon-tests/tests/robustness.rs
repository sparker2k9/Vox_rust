//! Robustness tests: malformed, truncated, oversized, and stalling
//! clients must never panic the server or poison later connections.

use std::time::Duration;

use horizon_tests::{test_context, TestClient};
use mc_core::uuid::Uuid;
use mc_protocol::cursor::{PacketCursor, PacketWriter};
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::ids::{configuration as cid, login as lid, play as pid};
use tokio::io::AsyncWriteExt;

fn handshake_for(protocol: i32, next: NextState) -> Handshake {
    Handshake {
        protocol_version: protocol,
        server_address: "127.0.0.1".to_string(),
        server_port: 25_565,
        next_state: next,
    }
}

/// The server must still answer a normal ping after the abusive client.
async fn server_still_alive(server: &mc_server::RunningServer) {
    let mut client = TestClient::connect(server)
        .await
        .expect("connect after abuse");
    client
        .send(0x00, &handshake_for(777, NextState::Status).encode_body())
        .await
        .expect("handshake");
    client.send(0x00, &[]).await.expect("status request");
    let frame = client.read_frame().await.expect("status response");
    assert_eq!(frame.id, 0x00);
}

#[tokio::test(flavor = "multi_thread")]
async fn random_garbage_after_handshake_never_panics() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    // Deterministic pseudo-random junk "frames". The server kicks us
    // partway through; a write error after that is the success path.
    let mut rng = mc_core::random::JavaRandom::new(42);
    for _ in 0..20 {
        let len = (rng.next_i32_bound(300) + 1) as usize;
        let body: Vec<u8> = (0..len).map(|_| rng.next_i32_bound(256) as u8).collect();
        let mut raw = Vec::new();
        mc_core::varint::write_varint(&mut raw, len as i32);
        raw.extend_from_slice(&body);
        if client.write_half.write_all(&raw).await.is_err() {
            break; // server closed the abusive connection
        }
    }
    // The server will either kick us or close on decode errors.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(frame) = client.read_frame().await {
            if frame.id == lid::DISCONNECT {
                break;
            }
        }
    })
    .await;

    server_still_alive(&server).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_frame_is_rejected() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    // Announce a frame beyond the 2^21-1 cap with a 4-byte VarInt.
    let mut raw = Vec::new();
    mc_core::varint::write_varlong(&mut raw, 8_388_609);
    raw.extend_from_slice(&[0u8; 16]);
    client
        .write_half
        .write_all(&raw)
        .await
        .expect("write oversized");
    let _ = tokio::time::timeout(Duration::from_secs(2), client.read_frame()).await;

    server_still_alive(&server).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn truncated_frame_then_eof_is_clean() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    // Announce a 100-byte frame and deliver 5, then close.
    let mut raw = Vec::new();
    mc_core::varint::write_varint(&mut raw, 100);
    raw.extend_from_slice(&[0xAB; 5]);
    client
        .write_half
        .write_all(&raw)
        .await
        .expect("write truncated");
    client.write_half.shutdown().await.expect("shutdown");

    server_still_alive(&server).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stalling_login_client_times_out_cleanly() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    // Never send Login Start: the packet timeout (500 ms in tests) must
    // produce a Disconnect, then a close.
    let kick = client.read_frame().await.expect("disconnect");
    assert_eq!(kick.id, lid::DISCONNECT);

    server_still_alive(&server).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_mid_configuration_is_handled() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string("MidConfig");
    start.bytes(&Uuid::offline_player_uuid("MidConfig").as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");
    // Read compression + success, acknowledge, then vanish mid-config.
    let compression = client.read_frame().await.expect("compression");
    assert_eq!(compression.id, lid::SET_COMPRESSION);
    client.set_compression(256);
    let success = client.read_frame().await.expect("success");
    assert_eq!(success.id, lid::LOGIN_SUCCESS);
    client
        .send(lid::LOGIN_ACKNOWLEDGED, &[])
        .await
        .expect("ack");
    drop(client);

    server_still_alive(&server).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fuzzed_login_stream_never_panics() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    // A fuzzed but plausibly-shaped login stream: valid handshake, then
    // semi-random frames with random lengths, compressed after the
    // server enables it.
    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string("Fuzz");
    start.bytes(&Uuid::offline_player_uuid("Fuzz").as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");

    let mut rng = mc_core::random::JavaRandom::new(0xF00D);
    for _ in 0..50 {
        // One packet: sometimes valid ids, sometimes nonsense, random
        // body lengths up to the compression threshold.
        let id = match rng.next_i32_bound(4) {
            0 => lid::LOGIN_ACKNOWLEDGED,
            1 => 0x02,
            2 => rng.next_i32_bound(0x100),
            _ => rng.next_i32(),
        };
        let len = rng.next_i32_bound(300) as usize;
        let mut body = Vec::with_capacity(len);
        for _ in 0..len {
            body.push(rng.next_i32_bound(256) as u8);
        }
        if client.send(id, &body).await.is_err() {
            break; // server kicked or closed us
        }
        // Also read whatever the server sends so pipes do not back up.
        let _ = tokio::time::timeout(Duration::from_millis(50), client.read_frame()).await;
    }

    server_still_alive(&server).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn play_state_survives_unhandled_packets() {
    let server = mc_server::spawn(test_context(777, 3, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    // Walk to play state.
    client
        .send(0x00, &handshake_for(777, NextState::Login).encode_body())
        .await
        .expect("handshake");
    let mut start = mc_protocol::cursor::PacketWriter::new();
    start.string("Ghost");
    start.bytes(&Uuid::offline_player_uuid("Ghost").as_bytes());
    client
        .send(lid::LOGIN_START, &start.finish())
        .await
        .expect("login start");
    let compression = client.read_frame().await.expect("compression");
    let mut c = PacketCursor::new(&compression.body);
    let _ = c.varint().unwrap();
    client.set_compression(256);
    let success = client.read_frame().await.expect("success");
    assert_eq!(success.id, lid::LOGIN_SUCCESS);
    client
        .send(lid::LOGIN_ACKNOWLEDGED, &[])
        .await
        .expect("ack");
    // Configuration: answer known packs, ack finish.
    loop {
        let frame = client.read_frame().await.expect("config packet");
        match frame.id {
            cid::SELECT_KNOWN_PACKS => {
                let mut reply = PacketWriter::new();
                reply.varint(0);
                client
                    .send(cid::KNOWN_PACKS, &reply.finish())
                    .await
                    .expect("known packs");
            }
            cid::FINISH_CONFIGURATION => {
                client
                    .send(cid::ACKNOWLEDGE_FINISH, &[])
                    .await
                    .expect("ack");
                break;
            }
            _ => {}
        }
    }
    // Play: confirm teleport, then send a stream of unhandled packets.
    loop {
        let frame = client.read_frame().await.expect("play packet");
        if frame.id == pid::PLAYER_POSITION {
            break;
        }
    }
    let mut confirm = PacketWriter::new();
    confirm
        .varint(1)
        .f64(8.5)
        .f64(-64.0)
        .f64(8.5)
        .f32(0.0)
        .f32(0.0);
    client
        .send(pid::CONFIRM_TELEPORTATION, &confirm.finish())
        .await
        .expect("confirm");
    for id in [0x7F, 0x99, 0xAB, 0xFF, 0x10] {
        client
            .send(pid::CLIENT_TICK_END, &[])
            .await
            .expect("tick end");
        client.send(id, &[1, 2, 3, 4, 5]).await.expect("unhandled");
    }
    // The server must still send keep-alives and accept replies.
    let keep_alive = loop {
        let frame = client.read_frame().await.expect("packet");
        if frame.id == pid::KEEP_ALIVE {
            break frame;
        }
    };
    client
        .send(pid::KEEP_ALIVE_REPLY, &keep_alive.body)
        .await
        .expect("reply");

    server.shutdown().await;
}
