//! Client-side protocol driver.
//!
//! Runs the login → configuration → play state machine against a server,
//! then exposes the raw play-state packet stream plus encoders for the
//! serverbound packets a first-person client needs. Packet *bodies* for
//! world data are handed back undecoded: the world format lives in
//! `mc-client-world`, which keeps this crate protocol-only.

pub mod error;
pub mod session;

pub use error::{ClientError, Result};
pub use session::{join, JoinOptions, Joined, PlaySession};
