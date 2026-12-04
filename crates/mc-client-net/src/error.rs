//! Client error type.

use std::fmt;

/// Convenience alias for client results.
pub type Result<T> = std::result::Result<T, ClientError>;

/// Errors surfaced while connecting, joining or playing.
#[derive(Debug)]
pub enum ClientError {
    /// Network failure.
    Io(std::io::Error),
    /// The server sent something we cannot interpret.
    Protocol(String),
    /// The server disconnected us; the message is already human-readable.
    Disconnected(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Io(e) => write!(f, "connection error: {e}"),
            ClientError::Protocol(why) => write!(f, "protocol error: {why}"),
            ClientError::Disconnected(reason) => write!(f, "disconnected: {reason}"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ClientError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ClientError {
    fn from(e: std::io::Error) -> Self {
        ClientError::Io(e)
    }
}
