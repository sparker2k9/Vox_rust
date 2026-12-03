//! World foundation for Horizon: chunks, paletted containers, the
//! network chunk-data codec, Anvil region files, level data, and the
//! void/classic-superflat generators.
//!
//! Protocol/state code lives in `mc-protocol`; this crate owns world
//! data only.

pub mod anvil;
pub mod chunk;
pub mod error;
pub mod generator;
pub mod level;
pub mod light;
pub mod network;
pub mod paletted;
pub mod tracking;
pub mod world;

pub use chunk::{Chunk, HeightmapKind, SECTION_COUNT};
pub use error::{Error, Result};
pub use world::{World, WorldConfig};
