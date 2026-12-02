//! Minecraft NBT (Named Binary Tag): reader and writer for all 13 tag
//! types, big-endian, with gzip/zlib auto-detection and Java-compatible
//! modified UTF-8 strings. No serde: values are a plain [`Value`] enum.

mod error;
mod io_reader;
mod io_writer;
mod modified_utf8;
mod value;

pub use error::{Error, Result};
pub use value::{Compound, TagId, Value};

use std::io::{Read, Write};

/// Maximum nesting depth accepted by the reader, mirroring the depth cap
/// the vanilla game applies when decoding NBT (512).
pub const MAX_DEPTH: u32 = 512;

/// Reads a root tag (type, name, payload) from an uncompressed stream.
///
/// The vanilla format stores a *named* root tag (almost always a
/// `TAG_Compound`); both parts are returned.
pub fn read_from<R: Read>(reader: &mut R) -> Result<(String, Value)> {
    let mut r = io_reader::Reader::new(reader);
    let root = r.read_named_value(0)?;
    Ok(root)
}

/// Reads a root tag from raw bytes, auto-detecting gzip (magic `1f 8b`),
/// zlib (first byte `0x78`) or uncompressed data.
pub fn from_bytes_auto(bytes: &[u8]) -> Result<(String, Value)> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = flate2::read::MultiGzDecoder::new(bytes);
        read_from(&mut decoder)
    } else if !bytes.is_empty() && bytes[0] == 0x78 {
        let mut decoder = flate2::read::ZlibDecoder::new(bytes);
        read_from(&mut decoder)
    } else {
        let mut cursor = std::io::Cursor::new(bytes);
        read_from(&mut cursor)
    }
}

/// Writes a root tag (with the given root name) to an uncompressed stream.
pub fn write_to<W: Write>(writer: &mut W, root_name: &str, root: &Value) -> Result<()> {
    let mut w = io_writer::Writer::new(writer);
    w.write_named_value(root_name, root)
}

/// Serializes a root tag to bytes, uncompressed.
pub fn to_vec(root_name: &str, root: &Value) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    write_to(&mut buf, root_name, root)?;
    Ok(buf)
}

/// Serializes a root tag to gzipped bytes.
pub fn to_vec_gzip(root_name: &str, root: &Value) -> Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    write_to(&mut encoder, root_name, root)?;
    Ok(encoder.finish()?)
}

/// Serializes a root tag to zlib-compressed bytes.
pub fn to_vec_zlib(root_name: &str, root: &Value) -> Result<Vec<u8>> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    write_to(&mut encoder, root_name, root)?;
    Ok(encoder.finish()?)
}
