//! Integration tests: a scripted protocol client pings the running
//! server over a real TCP socket, exactly like the vanilla client's
//! server-list ping (handshake -> status request -> ping/pong).

use std::time::Duration;

use mc_core::varint;
use mc_protocol::framing::PacketFrame;
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::status;
use mc_protocol::version::VersionInfo;
use mc_server::{RunningServer, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A minimal client-side connection for the status flow.
struct TestClient {
    stream: TcpStream,
}

impl TestClient {
    async fn connect(server: &RunningServer) -> std::io::Result<Self> {
        // The server reports its bind address (often 0.0.0.0); dial the
        // loopback interface on the bound port.
        Self::connect_addr(std::net::SocketAddr::new(
            std::net::IpAddr::from([127, 0, 0, 1]),
            server.addr.port(),
        ))
        .await
    }

    async fn connect_addr(addr: std::net::SocketAddr) -> std::io::Result<Self> {
        Ok(TestClient {
            stream: TcpStream::connect(addr).await?,
        })
    }

    async fn send(&mut self, frame: &PacketFrame) -> std::io::Result<()> {
        self.stream.write_all(&frame.to_bytes()).await
    }

    async fn read_frame(&mut self) -> std::io::Result<PacketFrame> {
        let len = self.read_varint().await?;
        assert!(
            (0..=mc_protocol::framing::MAX_FRAME_LEN).contains(&len),
            "frame length {len} out of range"
        );
        let mut payload = vec![0u8; len as usize];
        self.stream.read_exact(&mut payload).await?;
        let (id, id_len) = varint::decode_varint(&payload).expect("valid packet id");
        Ok(PacketFrame {
            id,
            body: payload[id_len..].to_vec(),
        })
    }

    async fn read_varint(&mut self) -> std::io::Result<i32> {
        let mut value: u32 = 0;
        for i in 0..varint::MAX_VARINT_SIZE {
            let byte = self.stream.read_u8().await?;
            value |= u32::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "VarInt too big",
        ))
    }

    /// Performs the full vanilla server-list ping and returns the parsed
    /// status JSON plus the pong echo.
    async fn ping(mut self, handshake: &Handshake) -> (serde_json::Value, i64) {
        self.send(&PacketFrame::new(0x00, &handshake.encode_body()))
            .await
            .expect("send handshake");
        self.send(&PacketFrame::new(0x00, &[]))
            .await
            .expect("send status request");
        let status_frame = self.read_frame().await.expect("read status response");
        assert_eq!(status_frame.id, 0x00, "status response id");
        let json: serde_json::Value =
            serde_json::from_slice(&status_frame.body).expect("status JSON parses");

        let payload: i64 = 0x0123_4567_89AB_CDEF;
        self.send(&PacketFrame::new(0x01, &payload.to_be_bytes()))
            .await
            .expect("send ping");
        let pong_frame = self.read_frame().await.expect("read pong");
        assert_eq!(pong_frame.id, 0x01, "pong id");
        assert_eq!(
            mc_protocol::status::decode_ping(&pong_frame.body),
            Some(payload),
            "pong echoes the ping payload"
        );
        (json, payload)
    }
}

async fn start_server(config: ServerConfig) -> RunningServer {
    // Always bind an ephemeral port: tests run in parallel, and the
    // default port 25565 would collide.
    let config = ServerConfig { port: 0, ..config };
    mc_server::spawn(config).await.expect("server binds")
}

fn handshake_for(protocol: i32) -> Handshake {
    Handshake {
        protocol_version: protocol,
        server_address: "127.0.0.1".to_string(),
        server_port: 25_565,
        next_state: NextState::Status,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_status_ping_roundtrip_with_fallback_version() {
    let server = start_server(ServerConfig {
        port: 0,
        motd: "integration motd".to_string(),
        max_players: 20,
        ..ServerConfig::default()
    })
    .await;

    let client = TestClient::connect(&server).await.expect("connect");
    let (json, _) = client.ping(&handshake_for(999)).await;

    // No discovered version: the server echoes the client's protocol so
    // the vanilla server list shows the entry as compatible.
    assert_eq!(json["version"]["name"], mc_server::FALLBACK_VERSION_NAME);
    assert_eq!(json["version"]["protocol"], 999);
    assert_eq!(json["players"]["online"], 0);
    assert_eq!(json["players"]["max"], 20);
    assert_eq!(json["description"]["text"], "integration motd");

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn status_uses_discovered_version_when_present() {
    let server = start_server(ServerConfig {
        port: 0,
        version: Some(VersionInfo {
            name: "26.3".to_string(),
            protocol: 12_345,
            release_time: Some("2026-01-01T00:00:00+00:00".to_string()),
            source: std::path::PathBuf::from("fixture"),
        }),
        ..ServerConfig::default()
    })
    .await;

    let client = TestClient::connect(&server).await.expect("connect");
    let (json, _) = client.ping(&handshake_for(999)).await;

    assert_eq!(json["version"]["name"], "26.3");
    assert_eq!(json["version"]["protocol"], 12_345);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn multiple_pings_and_connections_are_served() {
    let server = start_server(ServerConfig {
        port: 0,
        motd: "concurrent".to_string(),
        ..ServerConfig::default()
    })
    .await;

    let mut handles = Vec::new();
    for i in 0..8 {
        let addr =
            std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), server.addr.port());
        handles.push(tokio::spawn(async move {
            let client = TestClient::connect_addr(addr).await.expect("connect");
            let (json, _) = client.ping(&handshake_for(1000 + i)).await;
            assert_eq!(json["version"]["protocol"], 1000 + i);
        }));
    }
    for handle in handles {
        handle.await.expect("client task");
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_handshake_is_dropped() {
    let server = start_server(ServerConfig::default()).await;

    let mut client = TestClient::connect(&server).await.expect("connect");
    client
        .send(&PacketFrame::new(
            0x00,
            &Handshake {
                protocol_version: 999,
                server_address: "127.0.0.1".to_string(),
                server_port: 25_565,
                next_state: NextState::Login,
            }
            .encode_body(),
        ))
        .await
        .expect("send login handshake");

    // The server drops login connections in Milestone 1: the socket
    // should reach EOF (read returning 0 bytes) without a response.
    let mut byte = [0u8; 1];
    let result = tokio::time::timeout(Duration::from_secs(5), client.stream.read(&mut byte)).await;
    match result {
        Ok(Ok(0)) => {} // clean EOF: expected
        Ok(Ok(_)) => panic!("unexpected data for login attempt"),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("unexpected result: {other:?}"),
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_handshake_is_dropped_without_response() {
    let server = start_server(ServerConfig::default()).await;

    let mut client = TestClient::connect(&server).await.expect("connect");
    // A frame whose body is not a valid handshake (bad next-state 9).
    client
        .send(&PacketFrame::new(
            0x00,
            &[0x0F, 0x01, 0x63, 0xE7, 0x00, 0x09],
        ))
        .await
        .expect("send garbage");

    let mut byte = [0u8; 1];
    let result = tokio::time::timeout(Duration::from_secs(5), client.stream.read(&mut byte)).await;
    match result {
        Ok(Ok(0)) => {}
        Ok(Ok(_)) => panic!("unexpected data for garbage handshake"),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("unexpected result: {other:?}"),
    }
    server.shutdown().await;
}

#[test]
fn status_json_via_shared_builder_is_vanilla_shaped() {
    // Reuses the exact builder the server serves, so a fixture test can
    // pin the byte output.
    let json = status::status_response_json("26.3", 1, 0, 20, "motd").unwrap();
    assert_eq!(
        json,
        "{\"version\":{\"name\":\"26.3\",\"protocol\":1},\"players\":{\"online\":0,\"max\":20},\"description\":{\"text\":\"motd\"}}"
    );
}
