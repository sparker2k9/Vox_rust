//! The `horizon-server` binary: CLI parsing, version discovery, and the
//! server run loop until Ctrl-C.

use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use mc_protocol::version::{discover, resolve_minecraft_dir};
use mc_server::ServerConfig;

const USAGE: &str = "\
horizon-server — a from-scratch Minecraft: Java Edition server (Milestone 1: status ping)

Usage: horizon-server [options]

Options:
  --port <N>             Port to listen on (default 25565)
  --bind <ADDR>          Address to bind (default 0.0.0.0)
  --motd <TEXT>          Message of the day shown in the server list
  --max-players <N>      Reported maximum players (default 20)
  --minecraft-dir <DIR>  Path to the .minecraft directory (overrides
                         HORIZON_MINECRAFT_DIR and the platform default)
  --help                 Show this help

Version name and protocol number are read at runtime from the installed
game; nothing about the game is bundled with this project.
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[horizon] fatal: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut config = ServerConfig::default();
    let mut minecraft_dir: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value_for = |name: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("--{name} requires a value"))
        };
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--port" => {
                let value = value_for("port")?;
                config.port = value
                    .parse()
                    .map_err(|_| format!("invalid port: {value}"))?;
            }
            "--bind" => {
                let value = value_for("bind")?;
                config.bind_addr = value
                    .parse::<IpAddr>()
                    .map_err(|_| format!("invalid bind address: {value}"))?;
            }
            "--motd" => {
                config.motd = value_for("motd")?;
            }
            "--max-players" => {
                let value = value_for("max-players")?;
                config.max_players = value
                    .parse()
                    .map_err(|_| format!("invalid max-players: {value}"))?;
            }
            "--minecraft-dir" => {
                minecraft_dir = Some(PathBuf::from(value_for("minecraft-dir")?));
            }
            other => return Err(format!("unknown argument {other:?}\n\n{USAGE}")),
        }
    }

    // Discover version facts from the installed game. Failure is not
    // fatal: the server still pings, echoing the client's protocol.
    let dir = resolve_minecraft_dir(minecraft_dir.as_deref());
    match discover(&dir) {
        Ok(info) => {
            eprintln!(
                "[horizon] version {} protocol {} (from {})",
                info.name,
                info.protocol,
                info.source.display()
            );
            config.version = Some(info);
        }
        Err(e) => {
            eprintln!(
                "[horizon] warning: {e}; the server will echo the client's protocol number instead"
            );
        }
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot build tokio runtime: {e}"))?;

    runtime.block_on(async move {
        let port_display = config.port;
        let server = mc_server::spawn(config)
            .await
            .map_err(|e| format!("cannot bind port {port_display}: {e}"))?;
        eprintln!(
            "[horizon] listening on {} — add it to the multiplayer list",
            server.addr
        );
        match tokio::signal::ctrl_c().await {
            Ok(()) => eprintln!("[horizon] shutting down"),
            Err(e) => eprintln!("[horizon] ctrl_c unavailable: {e}; stopping"),
        }
        server.shutdown().await;
        Ok(())
    })
}
