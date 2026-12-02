//! Protocol error types.

use std::fmt;

/// Convenience alias for protocol results.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong while reading or writing protocol packets.
#[derive(Debug)]
pub enum Error {
    /// Underlying I/O failure (unexpected end of stream, socket closed...).
    Io(std::io::Error),
    /// A VarInt or VarLong exceeded its maximum encoded size (5 / 10 bytes).
    VarIntTooLong,
    /// A frame declared a length outside the accepted range.
    FrameTooLong { len: i32, max: i32 },
    /// A packet id was not valid for the current protocol state.
    UnexpectedPacketId(i32),
    /// A string contained invalid UTF-8.
    InvalidUtf8,
    /// A handshake declared an unknown next-state value.
    InvalidNextState(i32),
    /// JSON (de)serialization failure.
    Json(serde_json::Error),
    /// The installed game's version information could not be discovered.
    Version(String),
    /// A compressed zip entry could not be read from the client jar.
    Zip(String),
    /// A packet exceeded the version's size caps.
    PacketTooLarge { len: i32, max: i32 },
    /// zlib decompression failed or produced the wrong amount of data.
    Decompression(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io error: {e}"),
            Error::VarIntTooLong => write!(f, "VarInt/VarLong exceeds maximum size"),
            Error::FrameTooLong { len, max } => {
                write!(f, "packet frame of {len} bytes exceeds maximum of {max}")
            }
            Error::UnexpectedPacketId(id) => write!(f, "unexpected packet id 0x{id:02X}"),
            Error::InvalidUtf8 => write!(f, "string is not valid UTF-8"),
            Error::InvalidNextState(v) => write!(f, "handshake next-state {v} is invalid"),
            Error::Json(e) => write!(f, "json error: {e}"),
            Error::Version(why) => write!(f, "cannot discover version info: {why}"),
            Error::Zip(why) => write!(f, "zip error: {why}"),
            Error::PacketTooLarge { len, max } => {
                write!(f, "packet of {len} bytes exceeds maximum of {max}")
            }
            Error::Decompression(why) => write!(f, "decompression error: {why}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}

impl From<mc_core::varint::DecodeError> for Error {
    fn from(e: mc_core::varint::DecodeError) -> Self {
        match e {
            mc_core::varint::DecodeError::Incomplete => Error::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "incomplete varint",
            )),
            mc_core::varint::DecodeError::TooLarge => Error::VarIntTooLong,
        }
    }
}
