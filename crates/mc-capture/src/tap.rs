//! The packet tap: state tracking + framed parsing of one connection
//! direction, and the proxy entry point.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mc_protocol::codec::FrameCodec;
use mc_protocol::cursor::PacketCursor;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Protocol state of a connection, tracked per direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Handshake,
    Status,
    Login,
    Configuration,
    Play,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Handshake => "handshake",
            State::Status => "status",
            State::Login => "login",
            State::Configuration => "configuration",
            State::Play => "play",
        }
    }

    pub fn from_name(s: &str) -> Option<State> {
        match s {
            "handshake" => Some(State::Handshake),
            "status" => Some(State::Status),
            "login" => Some(State::Login),
            "configuration" => Some(State::Configuration),
            "play" => Some(State::Play),
            _ => None,
        }
    }
}

/// Which way a packet flowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Client to server.
    ClientToServer,
    /// Server to client.
    ServerToClient,
}

impl Direction {
    fn name(self) -> &'static str {
        match self {
            Direction::ClientToServer => "c2s",
            Direction::ServerToClient => "s2c",
        }
    }

    pub fn from_name(s: &str) -> Option<Direction> {
        match s {
            "c2s" => Some(Direction::ClientToServer),
            "s2c" => Some(Direction::ServerToClient),
            _ => None,
        }
    }
}

/// Clientbound login packet that enables compression.
const LOGIN_SET_COMPRESSION: i32 = 0x03;
/// Serverbound packet that acknowledges Login Success (login →
/// configuration).
const LOGIN_ACKNOWLEDGED: i32 = 0x03;
/// Serverbound packet that acknowledges Finish Configuration
/// (configuration → play).
const CONFIG_FINISH_ACKNOWLEDGED: i32 = 0x03;

/// One logged packet.
#[derive(Clone, Debug)]
pub struct LogEntry {
    pub ts_ms: u64,
    pub dir: Direction,
    pub state: State,
    pub id: i32,
    /// Bytes of the full packet payload (id + body), decompressed.
    pub packet_len: usize,
    pub compressed: bool,
    /// Full packet payload (id VarInt + body), decompressed, hex.
    pub hex: String,
}

/// Parses and logs one direction of a connection. Forwarding is done
/// elsewhere with the untouched bytes; the tap only observes copies.
pub struct DirectionTap {
    dir: Direction,
    state: State,
    codec: FrameCodec,
    /// Compression threshold once observed (mirrored across directions
    /// by the proxy).
    compression_threshold: Option<u32>,
    handshake_seen: bool,
}

impl DirectionTap {
    pub fn new(dir: Direction) -> Self {
        DirectionTap {
            dir,
            state: State::Handshake,
            codec: FrameCodec::new(),
            compression_threshold: None,
            handshake_seen: false,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Mirrors a state transition observed on the other direction.
    pub fn set_state(&mut self, state: State) {
        self.state = state;
    }

    pub fn compression_threshold(&self) -> Option<u32> {
        self.compression_threshold
    }

    /// Mirrors the compression mode learned from the other direction.
    pub fn set_compression_threshold(&mut self, threshold: u32) {
        self.compression_threshold = Some(threshold);
        self.codec.set_compression(threshold as i32);
    }

    /// Feeds raw socket bytes and returns complete packets for logging.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<LogEntry> {
        self.codec.push_bytes(bytes);
        let mut out = Vec::new();
        loop {
            match self.codec.next_frame() {
                Ok(Some(frame)) => {
                    if let Some(entry) = self.record(frame) {
                        out.push(entry);
                    }
                }
                Ok(None) => break,
                // Malformed input must not break the proxy: log and stop
                // parsing this direction (forwarding continues).
                Err(e) => {
                    eprintln!(
                        "[capture] {:?} framing error in {}: {e}; stopping decode of this direction",
                        self.dir,
                        self.state.name()
                    );
                    // Rebuild the codec preserving the compression mode;
                    // the stream is desynced for logging purposes only.
                    self.codec = FrameCodec::new();
                    if let Some(t) = self.compression_threshold {
                        self.codec.set_compression(t as i32);
                    }
                    break;
                }
            }
        }
        out
    }

    fn record(&mut self, frame: mc_protocol::framing::PacketFrame) -> Option<LogEntry> {
        // Log the state the packet was received in, before any
        // transition this packet itself triggers.
        let state_at_receipt = self.state;
        if self.dir == Direction::ClientToServer && self.state == State::Handshake {
            self.handle_handshake(&frame);
        } else if self.dir == Direction::ServerToClient
            && self.state == State::Login
            && frame.id == LOGIN_SET_COMPRESSION
        {
            let mut c = PacketCursor::new(&frame.body);
            if let Ok(threshold) = c.varint() {
                let threshold = u32::try_from(threshold).unwrap_or(u32::MAX);
                self.compression_threshold = Some(threshold);
                self.codec.set_compression(threshold as i32);
            }
        } else if self.dir == Direction::ClientToServer
            && self.state == State::Login
            && frame.id == LOGIN_ACKNOWLEDGED
        {
            self.state = State::Configuration;
        } else if self.dir == Direction::ClientToServer
            && self.state == State::Configuration
            && frame.id == CONFIG_FINISH_ACKNOWLEDGED
        {
            self.state = State::Play;
        }

        let compressed = self.compression_threshold.is_some();
        let mut hex = Vec::with_capacity(frame.body.len() + 5);
        mc_core::varint::write_varint(&mut hex, frame.id);
        hex.extend_from_slice(&frame.body);

        Some(LogEntry {
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            dir: self.dir,
            state: state_at_receipt,
            id: frame.id,
            packet_len: hex.len(),
            compressed,
            hex: hex.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        })
    }

    /// Decodes the client's handshake: protocol VarInt, address string,
    /// port u16, next state VarInt.
    fn handle_handshake(&mut self, frame: &mc_protocol::framing::PacketFrame) {
        self.handshake_seen = true;
        let mut c = PacketCursor::new(&frame.body);
        let next = (|| -> Option<i32> {
            let _protocol = c.varint().ok()?;
            let addr_len = c.varint().ok()?;
            let addr_len = usize::try_from(addr_len).ok()?;
            c.bytes(addr_len).ok()?;
            let _port = c.u16().ok()?;
            c.varint().ok()
        })()
        .unwrap_or(0);
        self.state = match next {
            1 => State::Status,
            _ => State::Login,
        };
    }
}

/// Runs the proxy: forwards bytes untouched between client and server,
/// logging a decoded copy of every packet to `out` (JSON Lines).
pub async fn run_proxy(
    listen: &str,
    server: &str,
    out: &Path,
    label: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = TcpListener::bind(listen).await?;
    eprintln!(
        "[capture] proxy listening on {listen} -> {server}, logging to {}",
        out.display()
    );

    let mut connection_id = 0u32;
    loop {
        let (client, peer) = listener.accept().await?;
        connection_id += 1;
        let out_file: PathBuf = if connection_id == 1 {
            out.to_path_buf()
        } else {
            out.with_file_name(format!(
                "{}-{connection_id}.jsonl",
                out.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("capture")
            ))
        };
        eprintln!(
            "[capture] connection #{connection_id} from {peer} -> {}",
            out_file.display()
        );
        tokio::spawn(pump_connection(
            client,
            server.to_string(),
            out_file,
            label.to_string(),
        ));
    }
}

async fn pump_connection(
    client: TcpStream,
    server_addr: String,
    out_file: PathBuf,
    label: String,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = TcpStream::connect(&server_addr).await?;
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();

    let mut c2s = DirectionTap::new(Direction::ClientToServer);
    let mut s2c = DirectionTap::new(Direction::ServerToClient);

    let mut writer = LogWriter::open(&out_file, label)?;
    let mut client_buf = vec![0u8; 65536];
    let mut server_buf = vec![0u8; 262_144];

    loop {
        tokio::select! {
            n = client_read.read(&mut client_buf) => {
                match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        server_write.write_all(&client_buf[..n]).await?;
                        for entry in c2s.feed(&client_buf[..n]) {
                            writer.write(&entry)?;
                        }
                        // The state transition triggered by the client's
                        // handshake or acknowledgements applies to both
                        // directions.
                        if s2c.state() != c2s.state() {
                            s2c.set_state(c2s.state());
                        }
                    }
                }
            }
            n = server_read.read(&mut server_buf) => {
                match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        client_write.write_all(&server_buf[..n]).await?;
                        for entry in s2c.feed(&server_buf[..n]) {
                            writer.write(&entry)?;
                        }
                        // Compression is negotiated clientbound but
                        // applies to both directions.
                        if let Some(t) = s2c.compression_threshold() {
                            if c2s.compression_threshold() != Some(t) {
                                c2s.set_compression_threshold(t);
                            }
                        }
                    }
                }
            }
        }
    }

    let _ = server_write.shutdown().await;
    let _ = client_write.shutdown().await;
    eprintln!("[capture] connection ended ({} events)", writer.count());
    Ok(())
}

/// JSONL writer with a session header.
struct LogWriter {
    file: std::fs::File,
    count: usize,
}

impl LogWriter {
    fn open(path: &Path, label: String) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let mut file = std::fs::File::create(path)?;
        let header = serde_json::json!({
            "format": "horizon-capture-v1",
            "label": label,
            "started": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
        });
        use std::io::Write as _;
        writeln!(file, "{header}")?;
        Ok(LogWriter { file, count: 0 })
    }

    fn write(&mut self, entry: &LogEntry) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        use std::io::Write as _;
        let record = serde_json::json!({
            "ts": entry.ts_ms,
            "dir": entry.dir.name(),
            "state": entry.state.name(),
            "id": entry.id,
            "packet_len": entry.packet_len,
            "compressed": entry.compressed,
            "hex": entry.hex,
        });
        writeln!(self.file, "{record}")?;
        self.count += 1;
        Ok(())
    }

    fn count(&self) -> usize {
        self.count
    }
}
