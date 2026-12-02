//! Minecraft protocol implementation for Horizon: packet framing,
//! handshake/status states, the ping/pong exchange, and runtime discovery
//! of the installed game's version name and protocol number.

pub mod codec;
pub mod configuration;
pub mod cursor;
pub mod error;
pub mod framing;
pub mod handshake;
pub mod ids;
pub mod login;
pub mod play;
pub mod status;
pub mod version;
pub mod zip;

#[cfg(feature = "async")]
pub mod async_codec;
