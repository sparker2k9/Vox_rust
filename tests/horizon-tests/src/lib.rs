//! Shared helpers for the workspace integration tests and the capture
//! bot: a scripted protocol client, and a synthetic vanilla cache for
//! hermetic tests.

use std::sync::Arc;
use std::time::Duration;

use mc_protocol::async_codec::AsyncFrameReader;
use mc_protocol::codec::FrameCodec;
use mc_protocol::framing::PacketFrame;
use mc_server::connection::ServerContext;
use mc_server::vanilla_cache::{ReplayPacket, Teleport, VanillaCache};
use mc_server::Settings;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

/// A scripted client for driving the server through any protocol state.
pub struct TestClient {
    pub reader: AsyncFrameReader<tokio::net::tcp::OwnedReadHalf>,
    pub write_half: tokio::net::tcp::OwnedWriteHalf,
    pub codec: FrameCodec,
}

impl TestClient {
    /// Connects to the loopback port of a running server.
    pub async fn connect(server: &mc_server::RunningServer) -> std::io::Result<Self> {
        Self::connect_addr(std::net::SocketAddr::new(
            std::net::IpAddr::from([127, 0, 0, 1]),
            server.addr.port(),
        ))
        .await
    }

    /// Connects to an explicit address (e.g. through a capture proxy).
    pub async fn connect_addr(addr: std::net::SocketAddr) -> std::io::Result<Self> {
        let stream = TcpStream::connect(addr).await?;
        let (read_half, write_half) = stream.into_split();
        Ok(TestClient {
            reader: AsyncFrameReader::new(read_half),
            write_half,
            codec: FrameCodec::new(),
        })
    }

    /// Sends a frame under the client's current compression mode.
    pub async fn send(&mut self, id: i32, body: &[u8]) -> std::io::Result<()> {
        let frame = PacketFrame::new(id, body);
        let bytes = self.codec.encode(&frame).expect("test frames are small");
        self.write_half.write_all(&bytes).await
    }

    /// Reads one framed packet.
    pub async fn read_frame(&mut self) -> std::io::Result<PacketFrame> {
        timeout(self.reader.read_frame()).await
    }

    /// Mirrors the server's Set Compression.
    pub fn set_compression(&mut self, threshold: i32) {
        self.codec.set_compression(threshold);
        self.reader.codec().set_compression(threshold);
    }
}

async fn timeout<F, T>(future: F) -> std::io::Result<T>
where
    F: std::future::Future<Output = std::io::Result<T>>,
{
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "test client read timed out",
            ))
        })
}

/// Builds a small synthetic cache so tests never need the real capture.
/// Packet contents are arbitrary; only the real client cares about
/// actual registry/chunk bytes.
pub fn synthetic_cache(protocol: i32, view_distance: i32) -> VanillaCache {
    let play_login = {
        let login = mc_protocol::play::PlayLogin {
            entity_id: 1,
            is_hardcore: false,
            dimension_names: vec!["minecraft:overworld".to_string()],
            max_players: 20,
            view_distance,
            simulation_distance: 5,
            reduced_debug_info: false,
            enable_respawn_screen: true,
            do_limited_crafting: false,
            dimension_type_id: 0,
            dimension_name: "minecraft:overworld".to_string(),
            hashed_seed: 0,
            game_mode: 1,
            previous_game_mode: 0,
            is_debug: false,
            is_flat: true,
            has_death_location: false,
            death_dimension_name: None,
            death_location: None,
            portal_cooldown: 0,
            sea_level: 63,
            online_mode: false,
            enforces_secure_chat: false,
        };
        let mut with_id = login.encode();
        with_id.insert(0, mc_protocol::ids::play::LOGIN as u8);
        ReplayPacket {
            id: mc_protocol::ids::play::LOGIN,
            payload: with_id,
        }
    };
    let registry_data = ReplayPacket {
        id: mc_protocol::ids::configuration::REGISTRY_DATA,
        // registry_data: registry id "minecraft:test" with zero entries.
        payload: [
            mc_protocol::ids::configuration::REGISTRY_DATA as u8,
            0x0d,
            b'm',
            b'i',
            b'n',
            b'e',
            b'c',
            b'r',
            b'a',
            b'f',
            b't',
            b':',
            b't',
            b'e',
            b's',
            b't',
            0x00,
        ]
        .to_vec(),
    };
    VanillaCache {
        protocol,
        compression_threshold: 256,
        teleport: Teleport {
            id: 1,
            x: 8.5,
            y: -64.0,
            z: 8.5,
            yaw: 0.0,
            pitch: 0.0,
        },
        center_chunk: (0, 0),
        config_replay: vec![
            // Marker: the server sends Select Known Packs here and waits.
            ReplayPacket {
                id: mc_server::vanilla_cache::REPLAY_MARKER_KNOWN_PACKS,
                payload: Vec::new(),
            },
            registry_data,
            ReplayPacket {
                id: mc_protocol::ids::configuration::UPDATE_TAGS,
                // update_tags: empty tag set.
                payload: vec![mc_protocol::ids::configuration::UPDATE_TAGS as u8, 0x00],
            },
        ],
        play_pre_position: vec![
            play_login,
            ReplayPacket {
                id: mc_protocol::ids::play::CHANGE_DIFFICULTY,
                payload: vec![mc_protocol::ids::play::CHANGE_DIFFICULTY as u8, 0x01, 0x00],
            },
            // The server substitutes the flags from its gamemode setting.
            ReplayPacket {
                id: mc_protocol::ids::play::PLAYER_ABILITIES,
                payload: vec![
                    mc_protocol::ids::play::PLAYER_ABILITIES as u8,
                    0x00,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            },
        ],
        play_post_position: vec![
            ReplayPacket {
                id: mc_protocol::ids::play::GAME_EVENT,
                // Game event 13: start waiting for chunks.
                payload: vec![
                    mc_protocol::ids::play::GAME_EVENT as u8,
                    13,
                    0x00,
                    0x00,
                    0x00,
                    0x00,
                ],
            },
            ReplayPacket {
                id: mc_protocol::ids::play::SET_CENTER_CHUNK,
                payload: vec![mc_protocol::ids::play::SET_CENTER_CHUNK as u8, 0x00, 0x00],
            },
        ],
    }
}

/// Builds a server context for tests with fast timeouts.
pub fn test_context(
    protocol: i32,
    view_distance: i32,
    version: Option<mc_protocol::version::VersionInfo>,
) -> Arc<ServerContext> {
    test_context_from(fast_test_settings(), protocol, view_distance, version)
}

/// The data registry test servers use: the real reports when the cache is
/// present, otherwise the minimal built-in registry.
pub fn test_registry() -> Arc<mc_data::DataRegistry> {
    Arc::new(
        mc_data::DataRegistry::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../cache/data-generator/reports"),
        )
        .unwrap_or_else(|_| mc_data::DataRegistry::minimal()),
    )
}

/// A test context with an explicit generator and world root, so tests that
/// need real blocks (not the default void world) do not collide with each
/// other's region files.
pub fn test_context_world(
    protocol: i32,
    view_distance: i32,
    generator: mc_world::generator::GeneratorKind,
    world_root: std::path::PathBuf,
) -> Arc<ServerContext> {
    let mut settings = fast_test_settings();
    settings.port = 0;
    settings.view_distance = view_distance;
    let cache = synthetic_cache(protocol, view_distance);
    let registry = test_registry();
    let world_config = mc_world::WorldConfig {
        root: world_root,
        generator,
    };
    let world = mc_world::World::open(&world_config, Arc::clone(&registry), protocol)
        .unwrap_or_else(|_| {
            mc_world::World::open(&world_config, Arc::clone(&registry), 777).unwrap()
        });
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
        updates: mc_server::connection::ServerContext::updates_channel(),
    })
}

/// Test settings: short timeouts so failure paths run quickly.
pub fn fast_test_settings() -> Settings {
    let mut settings = Settings {
        motd: "test server".to_string(),
        ..Settings::default()
    };
    settings.port = 0;
    settings.packet_timeout = Duration::from_millis(500);
    settings.keep_alive_interval = Duration::from_millis(150);
    settings.keep_alive_timeout = Duration::from_millis(400);
    settings
}

/// Builds a context from explicit settings.
pub fn test_context_from(
    settings: Settings,
    protocol: i32,
    view_distance: i32,
    version: Option<mc_protocol::version::VersionInfo>,
) -> Arc<ServerContext> {
    use std::sync::Arc as StdArc;
    let mut settings = settings;
    settings.port = 0;
    settings.view_distance = view_distance;
    let cache = synthetic_cache(protocol, view_distance);
    let registry = StdArc::new(
        mc_data::DataRegistry::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../cache/data-generator/reports"),
        )
        .unwrap_or_else(|_| mc_data::DataRegistry::minimal()),
    );
    let world_config = mc_world::WorldConfig {
        root: std::env::temp_dir().join("horizon-test-world"),
        generator: mc_world::generator::GeneratorKind::Void,
    };
    let world = mc_world::World::open(&world_config, StdArc::clone(&registry), protocol)
        .unwrap_or_else(|_| {
            mc_world::World::open(&world_config, StdArc::clone(&registry), 777).unwrap()
        });
    let interaction = mc_world::tracking::Interaction {
        registry: StdArc::clone(&registry),
    };
    Arc::new(ServerContext {
        settings,
        version,
        cache,
        world,
        registry,
        interaction,
        updates: mc_server::connection::ServerContext::updates_channel(),
    })
}
