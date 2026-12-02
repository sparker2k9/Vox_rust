//! Integration tests for the Milestone 1 status flow, re-run against the
//! Milestone 2 server stack.

use horizon_tests::{test_context, TestClient};
use mc_protocol::handshake::{Handshake, NextState};

fn handshake_for(protocol: i32) -> Handshake {
    Handshake {
        protocol_version: protocol,
        server_address: "127.0.0.1".to_string(),
        server_port: 25_565,
        next_state: NextState::Status,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn status_ping_with_fallback_version() {
    let server = mc_server::spawn(test_context(999, 5, None))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(999).encode_body())
        .await
        .expect("send handshake");
    client.send(0x00, &[]).await.expect("send status request");
    let frame = client.read_frame().await.expect("status response");
    assert_eq!(frame.id, 0x00);
    let json: serde_json::Value = serde_json::from_slice(&frame.body).expect("status JSON parses");

    // No discovered version: the cache protocol is echoed so the vanilla
    // server list shows the entry as compatible.
    assert_eq!(json["version"]["name"], "Horizon");
    assert_eq!(json["version"]["protocol"], 999);
    assert_eq!(json["players"]["online"], 0);
    assert_eq!(json["players"]["max"], 20);
    assert_eq!(json["description"]["text"], "test server");

    client
        .send(0x01, &0x0123_4567_89AB_CDEFu64.to_be_bytes())
        .await
        .expect("send ping");
    let pong = client.read_frame().await.expect("read pong");
    assert_eq!(pong.id, 0x01);
    assert_eq!(
        mc_protocol::status::decode_ping(&pong.body),
        Some(0x0123_4567_89AB_CDEF)
    );

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn status_ping_uses_discovered_version() {
    let version = mc_protocol::version::VersionInfo {
        name: "26.3".to_string(),
        protocol: 777,
        release_time: None,
        source: std::path::PathBuf::from("fixture"),
    };
    let server = mc_server::spawn(test_context(777, 5, Some(version)))
        .await
        .expect("server binds");

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(0x00, &handshake_for(777).encode_body())
        .await
        .expect("send handshake");
    client.send(0x00, &[]).await.expect("send status request");
    let frame = client.read_frame().await.expect("status response");
    let json: serde_json::Value = serde_json::from_slice(&frame.body).unwrap();
    assert_eq!(json["version"]["name"], "26.3");
    assert_eq!(json["version"]["protocol"], 777);

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_status_pings() {
    let server = mc_server::spawn(test_context(777, 5, None))
        .await
        .expect("server binds");

    let mut handles = Vec::new();
    for _ in 0..8 {
        let addr =
            std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), server.addr.port());
        handles.push(tokio::spawn(async move {
            let mut client = TestClient::connect_addr(addr).await.expect("connect");
            client
                .send(0x00, &handshake_for(777).encode_body())
                .await
                .expect("send handshake");
            client.send(0x00, &[]).await.expect("send request");
            let frame = client.read_frame().await.expect("response");
            assert_eq!(frame.id, 0x00);
        }));
    }
    for handle in handles {
        handle.await.expect("client task");
    }
    server.shutdown().await;
}
