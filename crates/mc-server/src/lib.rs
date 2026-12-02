//! Horizon server: a tokio TCP server that answers the vanilla
//! server-list ping and — since Milestone 2 — lets the real vanilla
//! client log in (offline mode), walk configuration, and stand in a
//! void world replayed from the user's own vanilla capture.

pub mod connection;
pub mod settings;
pub mod vanilla_cache;

pub use settings::{Settings, TomlFile, DEFAULT_PORT};
pub use vanilla_cache::VanillaCache;

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use connection::ServerContext;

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
pub async fn spawn(context: Arc<ServerContext>) -> std::io::Result<RunningServer> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(
        context.settings.bind_addr,
        context.settings.port,
    ))
    .await?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handle = tokio::spawn(accept_loop(listener, context, shutdown_rx));
    Ok(RunningServer {
        addr,
        shutdown: shutdown_tx,
        handle,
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
