//! Client-side world model: decodes the `level_chunk_with_light` payload,
//! tracks chunks, applies block and section-block updates, and answers
//! block lookups across chunk borders for the mesher.

pub mod chunk;
pub mod update;
pub mod world;

pub use chunk::{ClientChunk, ClientSection};
pub use world::ClientWorld;
