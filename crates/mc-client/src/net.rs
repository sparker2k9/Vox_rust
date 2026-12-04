//! The network thread: owns the play session and turns the packet stream
//! into [`NetEvent`]s for the window thread.
//!
//! Everything here runs on a dedicated tokio runtime so the event loop and
//! the renderer never block on socket reads. Keep-alives, pings, chunk
//! batch acknowledgements and teleport bookkeeping are handled inside this
//! thread; only things the world model and the camera care about are
//! forwarded.

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use mc_client_net::{join, JoinOptions, PlaySession};
use mc_client_world::chunk::ClientChunk;
use mc_protocol::cursor::PacketCursor;
use mc_protocol::ids::play as pid;
use mc_protocol::play::{PlayLogin, PlayerPositionSync};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Something the window thread needs to know about.
pub enum NetEvent {
    /// Play login decoded: entity id, view distance, dimension, game mode.
    Joined(Box<PlayLogin>),
    /// A decoded chunk, shareable with the mesh workers.
    Chunk(Arc<ClientChunk>),
    /// The server unloaded a chunk.
    Forget { x: i32, z: i32 },
    /// The server moved us; the client must confirm and adopt the position.
    Teleport(Box<PlayerPositionSync>),
    /// A single block update (decoded on the window thread).
    BlockUpdate(Vec<u8>),
    /// A section blocks update (decoded on the window thread).
    SectionBlocks(Vec<u8>),
    /// New chunk-streaming centre.
    CenterChunk { x: i32, z: i32 },
    /// Server-side held hotbar slot.
    HeldSlot(i32),
    /// The connection ended; the string is a human-readable reason.
    Disconnected(String),
}

/// A command from the window thread to the session.
pub enum NetCommand {
    /// One 20 TPS client tick. `moved` says whether to send the position.
    Tick {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        moved: bool,
    },
    ConfirmTeleport(Box<PlayerPositionSync>),
    Dig {
        x: i32,
        y: i32,
        z: i32,
        face: i32,
    },
    Place {
        x: i32,
        y: i32,
        z: i32,
        face: i32,
        cursor: [f32; 3],
    },
    SetHeldSlot(i32),
    Close,
}

/// Handle to the running network thread.
pub struct NetHandle {
    pub commands: UnboundedSender<NetCommand>,
    thread: Option<thread::JoinHandle<()>>,
}

impl NetHandle {
    /// Sends a command, ignoring failure (the thread is already gone).
    pub fn send(&self, command: NetCommand) {
        let _ = self.commands.send(command);
    }
}

impl Drop for NetHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(NetCommand::Close);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Connects (asynchronously, on its own thread) and streams events.
///
/// `total_states` is the registry size used to decode global-palette
/// chunk sections.
pub fn spawn(
    options: JoinOptions,
    total_states: usize,
    events: Sender<NetEvent>,
) -> Result<NetHandle, String> {
    let (command_tx, command_rx) = unbounded_channel();
    let thread = thread::Builder::new()
        .name("horizon-net".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = events.send(NetEvent::Disconnected(format!(
                        "cannot start network runtime: {e}"
                    )));
                    return;
                }
            };
            runtime.block_on(run(options, total_states, events, command_rx));
        })
        .map_err(|e| format!("cannot start network thread: {e}"))?;
    Ok(NetHandle {
        commands: command_tx,
        thread: Some(thread),
    })
}

async fn run(
    options: JoinOptions,
    total_states: usize,
    events: Sender<NetEvent>,
    mut commands: UnboundedReceiver<NetCommand>,
) {
    let joined = match join(&options).await {
        Ok(joined) => joined,
        Err(e) => {
            let _ = events.send(NetEvent::Disconnected(e.to_string()));
            return;
        }
    };
    let mut session: PlaySession = joined.session;
    if events
        .send(NetEvent::Joined(Box::new(joined.login)))
        .is_err()
    {
        return;
    }
    let mut reported_loaded = false;

    loop {
        tokio::select! {
            frame = session.read_frame() => {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        let _ = events.send(NetEvent::Disconnected("server closed the connection".to_string()));
                        return;
                    }
                    Err(e) => {
                        let _ = events.send(NetEvent::Disconnected(format!("connection error: {e}")));
                        return;
                    }
                };
                match frame.id {
                    pid::KEEP_ALIVE => {
                        if let Some(id) = mc_protocol::configuration::keepalive::decode_keep_alive(&frame.body) {
                            if session.keep_alive_reply(id).await.is_err() {
                                let _ = events.send(NetEvent::Disconnected("keep-alive write failed".to_string()));
                                return;
                            }
                        }
                    }
                    pid::PING => {
                        let _ = session.pong(&frame.body).await;
                    }
                    pid::DISCONNECT => {
                        let reason = mc_protocol::configuration::disconnect::decode_reason(&frame.body)
                            .unwrap_or_else(|| "(no reason given)".to_string());
                        let _ = events.send(NetEvent::Disconnected(reason));
                        return;
                    }
                    pid::LEVEL_CHUNK_WITH_LIGHT => {
                        match mc_client_world::chunk::decode_chunk_packet(&frame.body, total_states) {
                            Ok(decoded) => {
                                if events.send(NetEvent::Chunk(Arc::new(decoded.chunk))).is_err() {
                                    return;
                                }
                            }
                            Err(e) => tracing::warn!(error = %e, len = frame.body.len(), "cannot decode chunk"),
                        }
                    }
                    pid::FORGET_CHUNK => {
                        let mut cursor = PacketCursor::new(&frame.body);
                        if let Ok(packed) = cursor.i64() {
                            let x = (packed as u32) as i32;
                            let z = ((packed >> 32) as u32) as i32;
                            if events.send(NetEvent::Forget { x, z }).is_err() {
                                return;
                            }
                        }
                    }
                    pid::BLOCK_UPDATE => {
                        if events.send(NetEvent::BlockUpdate(frame.body)).is_err() {
                            return;
                        }
                    }
                    pid::SECTION_BLOCKS_UPDATE => {
                        if events.send(NetEvent::SectionBlocks(frame.body)).is_err() {
                            return;
                        }
                    }
                    pid::PLAYER_POSITION => {
                        match PlayerPositionSync::decode(PacketCursor::new(&frame.body)) {
                            Ok(sync) => {
                                if events.send(NetEvent::Teleport(Box::new(sync))).is_err() {
                                    return;
                                }
                            }
                            Err(e) => tracing::warn!(error = %e, "cannot decode player position"),
                        }
                    }
                    pid::SET_CENTER_CHUNK => {
                        let mut cursor = PacketCursor::new(&frame.body);
                        if let (Ok(x), Ok(z)) = (cursor.varint(), cursor.varint()) {
                            if events.send(NetEvent::CenterChunk { x, z }).is_err() {
                                return;
                            }
                        }
                    }
                    pid::SET_HELD_ITEM => {
                        let mut cursor = PacketCursor::new(&frame.body);
                        if let Ok(slot) = cursor.varint() {
                            if events.send(NetEvent::HeldSlot(slot)).is_err() {
                                return;
                            }
                        }
                    }
                    pid::CHUNK_BATCH_START | pid::BUNDLE_DELIMITER => {}
                    pid::CHUNK_BATCH_FINISHED => {
                        let count = PacketCursor::new(&frame.body).varint().unwrap_or(0);
                        let desired = (count.max(1) as f32).clamp(1.0, 64.0);
                        let _ = session.chunk_batch_received(desired).await;
                        if !reported_loaded {
                            reported_loaded = true;
                            let _ = session.player_loaded().await;
                        }
                    }
                    other => {
                        tracing::trace!(id = other, len = frame.body.len(), "unhandled play packet");
                    }
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { break };
                let result = match command {
                    NetCommand::Tick { x, y, z, yaw, pitch, moved } => {
                        if moved {
                            match session.send_position_rotation(x, y, z, yaw, pitch, false).await {
                                Ok(()) => session.client_tick_end().await,
                                Err(e) => Err(e),
                            }
                        } else {
                            session.client_tick_end().await
                        }
                    }
                    NetCommand::ConfirmTeleport(sync) => session.confirm_teleport(&sync).await,
                    NetCommand::Dig { x, y, z, face } => session.player_action(0, x, y, z, face).await,
                    NetCommand::Place { x, y, z, face, cursor } => {
                        session.use_item_on(x, y, z, face, cursor).await
                    }
                    NetCommand::SetHeldSlot(slot) => session.set_held_slot(slot).await,
                    NetCommand::Close => {
                        session.close().await;
                        break;
                    }
                };
                if let Err(e) = result {
                    let _ = events.send(NetEvent::Disconnected(format!("write failed: {e}")));
                    return;
                }
            }
        }
    }
}
