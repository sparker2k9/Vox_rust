//! The `horizon-server` binary: settings resolution, strict version and
//! cache verification, tracing setup, and the run loop until Ctrl-C.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use mc_protocol::version::{discover_strict, resolve_minecraft_dir};
use mc_server::connection::ServerContext;
use mc_server::{Settings, TomlFile, VanillaCache};

const USAGE: &str = "\
horizon-server — a from-scratch Minecraft: Java Edition server (Milestone 2: login, configuration, void world)

Usage: horizon-server [options]

Options:
  --port <N>             Port to listen on (default 25565)
  --bind <ADDR>          Address to bind (default 0.0.0.0)
  --motd <TEXT>          Message of the day shown in the server list
  --max-players <N>      Reported maximum players (default 20)
  --view-distance <N>    Server view distance sent to clients (2-32, default 5)
  --gamemode <N>         0 survival, 1 creative, 2 adventure, 3 spectator (default 1)
  --online-mode <BOOL>   NOT IMPLEMENTED: when true, logins are rejected with a
                         clear message (offline mode is the supported path)
  --compression-threshold <N>  Login compression threshold (default 256)
  --version-id <ID>      Vanilla version folder to verify (default 26.3)
  --minecraft-dir <DIR>  Path to the .minecraft directory
  --cache-dir <DIR>      Vanilla capture cache directory (default cache/vanilla)
  --help                 Show this help

Version name and protocol number are verified at startup against the
installed vanilla game (versions/<version-id>/), and the login/configuration/play
data is replayed from the capture cache in --cache-dir. Nothing derived
from the game is ever committed.
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("[horizon] fatal: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return Ok(());
    }

    let mut settings = Settings::default();
    let toml = TomlFile::load(PathBuf::from("server.toml").as_path())?;
    settings.apply_toml(&toml)?;
    settings.apply_args(&args)?;

    // Logging: every state transition, unhandled packets with id+hex.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    // Strict version verification: the vanilla version folder must exist
    // and its jar must carry the expected protocol.
    let minecraft_dir = resolve_minecraft_dir(settings.minecraft_dir.as_deref());
    let version =
        discover_strict(&minecraft_dir, &settings.version_id).map_err(|e| e.to_string())?;
    tracing::info!(
        name = %version.name,
        protocol = version.protocol,
        source = %version.source.display(),
        "vanilla version verified"
    );

    // Runtime data from the user's own vanilla capture.
    let cache = VanillaCache::load(&settings)?;
    cache.verify_protocol(version.protocol)?;
    tracing::info!(
        config_packets = cache.config_replay.len(),
        play_packets = cache.play_pre_position.len() + cache.play_post_position.len(),
        compression_threshold = cache.compression_threshold,
        "capture cache loaded"
    );

    let registry = Arc::new(
        mc_data::DataRegistry::load(&settings.cache_dir.join("../data-generator/reports"))
            .map_err(|e| format!("cannot load block registry: {e}"))?,
    );
    tracing::info!(
        states = registry.state_count(),
        "block-state palette loaded"
    );

    let world_config = mc_world::WorldConfig {
        root: settings.world_dir.clone(),
        generator: mc_world::generator::GeneratorKind::from_setting(&settings.level_type)
            .ok_or_else(|| format!("unknown level-type: {}", settings.level_type))?,
    };
    let world = mc_world::World::open(&world_config, Arc::clone(&registry), version.protocol)
        .map_err(|e| format!("cannot open world: {e}"))?;
    tracing::info!(
        generator = ?world_config.generator,
        spawn = ?world.spawn,
        "world opened"
    );

    let interaction = mc_world::tracking::Interaction {
        registry: Arc::clone(&registry),
    };

    let context = Arc::new(ServerContext {
        settings: settings.clone(),
        version: Some(version),
        cache,
        world,
        registry: Arc::clone(&registry),
        interaction,
        updates: mc_server::connection::ServerContext::updates_channel(),
    });

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot build tokio runtime: {e}"))?;

    runtime.block_on(async move {
        let server = mc_server::spawn(context)
            .await
            .map_err(|e| format!("cannot bind {}:{}: {e}", settings.bind_addr, settings.port))?;
        tracing::info!(
            addr = %server.addr,
            motd = %settings.motd,
            "listening — add it to the multiplayer list"
        );
        match tokio::signal::ctrl_c().await {
            Ok(()) => tracing::info!("shutting down"),
            Err(e) => tracing::warn!(error = %e, "ctrl_c unavailable; stopping"),
        }
        server.shutdown().await;
        Ok(())
    })
}
