//! Horizon server: a tokio TCP server that answers the vanilla
//! server-list ping so the real Minecraft client shows the server as
//! online, with a custom MOTD, `0/<max>` players, and the version name
//! and protocol number discovered from the installed game.

use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use mc_core::varint;
use mc_protocol::framing::{handshake_ids, status_ids, PacketFrame, MAX_FRAME_LEN};
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::status;
use mc_protocol::version::VersionInfo;

/// The default Minecraft server port.
pub const DEFAULT_PORT: u16 = 25_565;
/// Version name used when the installed game could not be discovered.
pub const FALLBACK_VERSION_NAME: &str = "Horizon";
/// How long to wait for the handshake before dropping the connection
/// (the vanilla server uses 30 seconds).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for follow-up status packets.
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);

/// Server configuration.
#[derive(Clone)]
pub struct ServerConfig {
    /// Address to bind. Defaults to all interfaces.
    pub bind_addr: IpAddr,
    /// Port to bind. Defaults to 25565; port 0 binds an ephemeral port
    /// (useful for tests).
    pub port: u16,
    /// The message of the day shown in the server list.
    pub motd: String,
    /// Reported maximum player count.
    pub max_players: i32,
    /// Version facts discovered from the installed game, if any. When
    /// absent, the server echoes the connecting client's protocol number
    /// so the server list still shows it as compatible.
    pub version: Option<VersionInfo>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            bind_addr: IpAddr::from([0, 0, 0, 0]),
            port: DEFAULT_PORT,
            motd: "A Horizon server \u{2014} vanilla parity in Rust".to_string(),
            max_players: 20,
            version: None,
        }
    }
}

/// A running server: its bound address plus a shutdown control.
pub struct RunningServer {
    /// The address the server is listening on.
    pub addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

impl RunningServer {
    /// Stops accepting connections, waits for the accept loop to finish,
    /// and returns once the server is down.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let _ = self.handle.await;
    }
}

/// Binds the server and starts the accept loop in the background.
pub async fn spawn(config: ServerConfig) -> std::io::Result<RunningServer> {
    let listener = TcpListener::bind(SocketAddr::new(config.bind_addr, config.port)).await?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handle = tokio::spawn(accept_loop(listener, config, shutdown_rx));
    Ok(RunningServer {
        addr,
        shutdown: shutdown_tx,
        handle,
    })
}

async fn accept_loop(
    listener: TcpListener,
    config: ServerConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => return,
            accepted = listener.accept() => {
                match accepted {
                    Ok((socket, peer)) => {
                        let config = config.clone();
                        tokio::spawn(handle_connection(socket, peer, config));
                    }
                    Err(e) => {
                        eprintln!("[horizon] accept failed: {e}");
                    }
                }
            }
        }
    }
}

async fn handle_connection(socket: TcpStream, peer: SocketAddr, config: ServerConfig) {
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = BufReader::new(read_half);

    // The first packet must be the handshake, within the timeout.
    let handshake =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame_async(&mut reader)).await {
            Ok(Ok(frame)) if frame.id == handshake_ids::INTENTION => {
                Handshake::decode(Cursor::new(&frame.body))
            }
            Ok(Ok(frame)) => {
                eprintln!(
                    "[horizon] {peer}: expected handshake, got packet 0x{:02X}",
                    frame.id
                );
                return;
            }
            Ok(Err(e)) => {
                eprintln!("[horizon] {peer}: handshake read failed: {e}");
                return;
            }
            Err(_) => {
                eprintln!("[horizon] {peer}: handshake timed out");
                return;
            }
        };
    let handshake = match handshake {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[horizon] {peer}: malformed handshake: {e}");
            return;
        }
    };
    eprintln!(
        "[horizon] {peer}: handshake protocol={} address={} port={} next={}",
        handshake.protocol_version,
        handshake.server_address,
        handshake.server_port,
        match handshake.next_state {
            NextState::Status => "status",
            NextState::Login => "login",
        }
    );

    match handshake.next_state {
        NextState::Status => {
            status_flow(
                &mut reader,
                &mut write_half,
                &config,
                handshake.protocol_version,
            )
            .await;
        }
        // Login is Milestone 2; for now drop the connection.
        NextState::Login => {}
    }
}

/// Serves the status state: any number of status requests followed by a
/// ping, whose pong closes the exchange.
async fn status_flow(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    write_half: &mut tokio::net::tcp::OwnedWriteHalf,
    config: &ServerConfig,
    client_protocol: i32,
) {
    loop {
        let frame = match tokio::time::timeout(STATUS_TIMEOUT, read_frame_async(reader)).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(e)) => {
                if e.kind() != std::io::ErrorKind::UnexpectedEof {
                    eprintln!("[horizon] status read failed: {e}");
                }
                return;
            }
            Err(_) => {
                eprintln!("[horizon] status exchange timed out");
                return;
            }
        };

        match frame.id {
            status_ids::STATUS_REQUEST => {
                let json = status_response_for(config, client_protocol);
                let response = PacketFrame::new(status_ids::STATUS_RESPONSE, json.as_bytes());
                if let Err(e) = write_half.write_all(&response.to_bytes()).await {
                    eprintln!("[horizon] status write failed: {e}");
                    return;
                }
            }
            status_ids::PING_REQUEST => match status::decode_ping(&frame.body) {
                Some(payload) => {
                    let pong =
                        PacketFrame::new(status_ids::PONG_RESPONSE, &status::encode_pong(payload));
                    if let Err(e) = write_half.write_all(&pong.to_bytes()).await {
                        eprintln!("[horizon] pong write failed: {e}");
                    }
                    return;
                }
                None => {
                    eprintln!("[horizon] malformed ping payload");
                    return;
                }
            },
            other => {
                eprintln!("[horizon] unexpected status-state packet 0x{other:02X}");
                return;
            }
        }
    }
}

/// Builds the status response JSON for a connection. Prefers the
/// discovered version facts; without them, echoes the client's protocol
/// number so the vanilla server list still shows the server as
/// compatible.
pub fn status_response_for(config: &ServerConfig, client_protocol: i32) -> String {
    let (name, protocol) = match &config.version {
        Some(info) => (info.name.as_str(), info.protocol),
        None => (FALLBACK_VERSION_NAME, client_protocol),
    };
    status::status_response_json(name, protocol, 0, config.max_players, &config.motd)
        .unwrap_or_else(|_| "{}".to_string())
}

/// Reads one framed packet from an async reader. VarInts are read byte
/// at a time through the caller's `BufReader`, so this stays simple and
/// correct; status-state packets are tiny.
async fn read_frame_async<R>(reader: &mut R) -> std::io::Result<PacketFrame>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let len = read_varint_async(reader).await?;
    if !(0..=MAX_FRAME_LEN).contains(&len) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("frame length {len} out of range"),
        ));
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).await?;
    let (id, id_len) = varint::decode_varint(&payload).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("bad varint: {e:?}"),
        )
    })?;
    Ok(PacketFrame {
        id,
        body: payload[id_len..].to_vec(),
    })
}

/// Async VarInt reader with the same 5-byte cap and truncation semantics
/// as `mc_core::varint::read_varint_from`.
async fn read_varint_async<R>(reader: &mut R) -> std::io::Result<i32>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut value: u32 = 0;
    for i in 0..varint::MAX_VARINT_SIZE {
        let byte = reader.read_u8().await?;
        value |= u32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "VarInt is too big",
    ))
}
