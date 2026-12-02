//! Error types for NBT decoding and encoding.

use std::fmt;

/// Convenience alias for NBT results.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong while reading or writing NBT.
#[derive(Debug)]
pub enum Error {
    /// Underlying I/O failure (including unexpected end of data).
    Io(std::io::Error),
    /// A tag id outside 0..=13, or a TAG_End where a real tag is required.
    UnexpectedTagId(u8),
    /// A length prefix (array or list) was negative, which the vanilla
    /// decoder also rejects (Java would throw NegativeArraySizeException).
    NegativeLength(i32),
    /// A string encodes to more than 65535 bytes; the format stores the
    /// length as an unsigned 16-bit integer and Java's writeUTF throws
    /// UTFDataFormatException in that case.
    StringTooLong(usize),
    /// Nesting deeper than [`crate::MAX_DEPTH`] (512), matching the limit
    /// the vanilla game applies through its NBT accountant.
    DepthExceeded,
    /// Malformed modified UTF-8 (bad continuation bytes, lone surrogates,
    /// 4-byte sequences, ...).
    InvalidModifiedUtf8(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io error: {e}"),
            Error::UnexpectedTagId(id) => write!(f, "unexpected NBT tag id {id}"),
            Error::NegativeLength(len) => write!(f, "negative NBT array/list length {len}"),
            Error::StringTooLong(len) => {
                write!(f, "NBT string is {len} bytes, maximum is 65535")
            }
            Error::DepthExceeded => write!(f, "NBT nesting deeper than the maximum depth"),
            Error::InvalidModifiedUtf8(why) => write!(f, "malformed modified UTF-8: {why}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
