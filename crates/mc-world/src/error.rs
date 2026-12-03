//! World-layer error types.

use std::fmt;

/// Convenience alias for world results.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors from chunk, region and level handling.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Invalid or corrupted world data.
    Region(String),
    /// NBT decoding failure inside a chunk.
    Nbt(mc_nbt::Error),
    /// The block-state registry rejected an operation.
    Data(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io error: {e}"),
            Error::Region(why) => write!(f, "region error: {why}"),
            Error::Nbt(e) => write!(f, "nbt error: {e}"),
            Error::Data(why) => write!(f, "data error: {why}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Nbt(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<mc_nbt::Error> for Error {
    fn from(e: mc_nbt::Error) -> Self {
        Error::Nbt(e)
    }
}
