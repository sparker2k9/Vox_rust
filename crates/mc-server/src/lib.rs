//! Horizon server: a tokio TCP server that answers the vanilla
//! server-list ping and — since Milestone 2 — lets the real vanilla
//! client log in (offline mode), walk configuration, and stand in a
//! void world replayed from the user's own vanilla capture.

pub mod connection;
pub mod settings;
pub mod vanilla_cache;

pub use settings::{Settings, TomlFile, DEFAULT_PORT};
pub use vanilla_cache::VanillaCache;

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use connection::ServerContext;

/// A running server: its bound address(es) plus a shutdown control.
pub struct RunningServer {
    /// The primary (IPv4) address the server is listening on.
    pub addr: SocketAddr,
    /// Every bound address (IPv4 plus IPv6 when dual-stack was possible).
    pub addrs: Vec<SocketAddr>,
    shutdown: watch::Sender<bool>,
    handles: Vec<JoinHandle<()>>,
}

impl RunningServer {
    /// Stops accepting connections, waits for the accept loops to finish,
    /// and returns once the server is down.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        for handle in self.handles {
            let _ = handle.await;
        }
    }
}

/// Binds the server and starts the accept loops in the background.
///
/// When the configured bind address is the unspecified IPv4 address
/// (`0.0.0.0`), the server additionally binds `[::]` on the same port so
/// clients that resolve `localhost` to `::1` can connect. IPv4-mapped
/// double-accept is avoided: whichever stack the OS gives us, the other
/// family has its own listener.
pub async fn spawn(context: Arc<ServerContext>) -> std::io::Result<RunningServer> {
    let port = context.settings.port;
    let v4 =
        tokio::net::TcpListener::bind(SocketAddr::new(context.settings.bind_addr, port)).await?;
    let v4_addr = v4.local_addr()?;

    let mut listeners = vec![v4];
    let mut addrs = vec![v4_addr];
    let dual_stack = context.settings.bind_addr == IpAddr::from([0, 0, 0, 0]);
    if dual_stack {
        match tokio::net::TcpListener::bind(SocketAddr::new(
            IpAddr::from(Ipv6Addr::UNSPECIFIED),
            port,
        ))
        .await
        {
            Ok(v6) => {
                addrs.push(v6.local_addr()?);
                listeners.push(v6);
                tracing::info!(addr = %addrs.last().unwrap(), "also listening on IPv6");
            }
            // No IPv6 support (or the port is taken by the dual-stack
            // mapping): the IPv4 listener alone is fine.
            Err(_) => {}
        }
    }

    let (shutdown_tx, _) = watch::channel(false);
    let mut handles = Vec::new();
    for listener in listeners {
        let context = Arc::clone(&context);
        let shutdown_rx = shutdown_tx.subscribe();
        handles.push(tokio::spawn(accept_loop(listener, context, shutdown_rx)));
    }

    Ok(RunningServer {
        addr: v4_addr,
        addrs,
        shutdown: shutdown_tx,
        handles,
    })
}

async fn accept_loop(
    listener: tokio::net::TcpListener,
    context: Arc<ServerContext>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => return,
            accepted = listener.accept() => {
                match accepted {
                    Ok((socket, peer)) => {
                        let context = Arc::clone(&context);
                        tokio::spawn(connection::handle_connection(socket, peer, context));
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "accept failed");
                    }
                }
            }
        }
    }
}
