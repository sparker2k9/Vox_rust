//! Horizon: a from-scratch reimplementation of Minecraft: Java Edition
//! server logic in Rust, targeting vanilla parity.
//!
//! This crate provides Java-compatible primitives used across the project:
//!
//! * [`random::JavaRandom`] — a bit-exact reimplementation of
//!   `java.util.Random` (the 48-bit LCG), including `nextInt(bound)`,
//!   `nextLong`, `nextDouble`, `nextFloat` and `nextGaussian`.
//! * [`varint`] — Minecraft's VarInt/VarLong encoding (LEB128, 5/10 bytes).
//! * [`uuid::Uuid`] — a minimal UUID type with canonical hyphenated
//!   parsing/formatting as used by the protocol.

pub mod md5;
pub mod random;
pub mod uuid;
pub mod varint;
