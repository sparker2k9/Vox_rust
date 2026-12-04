//! A minimal ZIP reader, just enough to pull `version.json` out of the
//! installed client jar.
//!
//! The client jar is a standard (non-ZIP64) archive. We locate the end-of-
//! central-directory record by scanning the file tail, walk the central
//! directory, and decompress the wanted entry (stored or raw-deflate),
//! verifying its CRC-32. Reading the jar at runtime keeps the project
//! free of any game files while still sourcing version data from the
//! user's own installation.

use std::io::Read;
use std::path::Path;

use crate::error::{Error, Result};

const EOCD_SIGNATURE: u32 = 0x0605_4B50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4B50;
const LOCAL_SIGNATURE: u32 = 0x0403_4B50;
const EOCD_MIN_SIZE: usize = 22;
const MAX_COMMENT_LEN: usize = 65_535;
const MAX_ENTRY_BYTES: usize = 1024 * 1024;

/// Reads one entry from a zip file into memory.
///
/// `whole_file` must contain the entire archive. The entry is matched by
/// exact name and must use the stored (0) or deflate (8) method.
pub fn read_entry(whole_file: &[u8], entry_name: &str) -> Result<Vec<u8>> {
    let eocd = find_eocd(whole_file)?;
    let num_entries = u16_le(whole_file, eocd + 10);
    let cd_size = u32_le(whole_file, eocd + 12) as usize;
    let cd_offset = u32_le(whole_file, eocd + 16) as usize;

    if cd_offset
        .checked_add(cd_size)
        .is_none_or(|end| end > whole_file.len())
    {
        return Err(Error::Zip("central directory lies outside the file".into()));
    }

    let mut pos = cd_offset;
    for _ in 0..num_entries {
        let entry = CentralEntry::parse(whole_file, pos)?;
        if entry.name == entry_name {
            return extract(whole_file, &entry);
        }
        pos = entry.next_pos;
    }
    Err(Error::Zip(format!("entry {entry_name:?} not found in jar")))
}

/// Reads one entry directly from a jar file on disk.
pub fn read_entry_from_file(jar: &Path, entry_name: &str) -> Result<Vec<u8>> {
    let bytes = std::fs::read(jar).map_err(|e| Error::Zip(format!("cannot read jar: {e}")))?;
    read_entry(&bytes, entry_name)
}

/// Reads every entry whose name starts with `prefix`, in archive order.
///
/// This walks the central directory once, so loading a whole asset
/// directory (for example all block textures) costs a single pass
/// instead of one full scan per entry.
pub fn read_entries_with_prefix(whole_file: &[u8], prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let eocd = find_eocd(whole_file)?;
    let num_entries = u16_le(whole_file, eocd + 10);
    let cd_size = u32_le(whole_file, eocd + 12) as usize;
    let cd_offset = u32_le(whole_file, eocd + 16) as usize;

    if cd_offset
        .checked_add(cd_size)
        .is_none_or(|end| end > whole_file.len())
    {
        return Err(Error::Zip("central directory lies outside the file".into()));
    }

    let mut entries = Vec::new();
    let mut pos = cd_offset;
    for _ in 0..num_entries {
        let entry = CentralEntry::parse(whole_file, pos)?;
        if entry.name.starts_with(prefix) {
            let data = extract(whole_file, &entry)?;
            entries.push((entry.name.clone(), data));
        }
        pos = entry.next_pos;
    }
    Ok(entries)
}

struct CentralEntry {
    name: String,
    compression_method: u16,
    compressed_size: usize,
    crc32: u32,
    local_header_offset: usize,
    next_pos: usize,
}

impl CentralEntry {
    fn parse(data: &[u8], pos: usize) -> Result<CentralEntry> {
        const HEADER: usize = 46;
        if pos + HEADER > data.len() || u32_le(data, pos) != CENTRAL_SIGNATURE {
            return Err(Error::Zip("bad central directory entry".into()));
        }
        let name_len = u16_le(data, pos + 28) as usize;
        let extra_len = u16_le(data, pos + 30) as usize;
        let comment_len = u16_le(data, pos + 32) as usize;
        let entry_len = HEADER + name_len + extra_len + comment_len;
        if pos + entry_len > data.len() {
            return Err(Error::Zip("truncated central directory entry".into()));
        }
        let compression_method = u16_le(data, pos + 10);
        let crc32 = u32_le(data, pos + 16);
        let compressed_size = u32_le(data, pos + 20) as usize;
        let local_header_offset = u32_le(data, pos + 42) as usize;
        let name_bytes = &data[pos + HEADER..pos + HEADER + name_len];
        let name = String::from_utf8(name_bytes.to_vec())
            .map_err(|_| Error::Zip("entry name is not UTF-8".into()))?;
        Ok(CentralEntry {
            name,
            compression_method,
            compressed_size,
            crc32,
            local_header_offset,
            next_pos: pos + entry_len,
        })
    }
}

fn extract(data: &[u8], entry: &CentralEntry) -> Result<Vec<u8>> {
    const LOCAL_HEADER: usize = 30;
    let pos = entry.local_header_offset;
    if pos + LOCAL_HEADER > data.len() || u32_le(data, pos) != LOCAL_SIGNATURE {
        return Err(Error::Zip("bad local file header".into()));
    }
    let name_len = u16_le(data, pos + 26) as usize;
    let extra_len = u16_le(data, pos + 28) as usize;
    let data_start = pos + LOCAL_HEADER + name_len + extra_len;
    let data_end = data_start
        .checked_add(entry.compressed_size)
        .ok_or_else(|| Error::Zip("entry size overflow".into()))?;
    if data_end > data.len() {
        return Err(Error::Zip("entry data lies outside the file".into()));
    }
    let compressed = &data[data_start..data_end];

    let mut decompressed = Vec::new();
    match entry.compression_method {
        0 => decompressed = compressed.to_vec(),
        8 => {
            let decoder = flate2::read::DeflateDecoder::new(compressed);
            decoder
                .take(MAX_ENTRY_BYTES as u64)
                .read_to_end(&mut decompressed)
                .map_err(|e| Error::Zip(format!("deflate failed: {e}")))?;
        }
        method => {
            return Err(Error::Zip(format!(
                "unsupported compression method {method}"
            )))
        }
    }

    let crc = crc32(&decompressed);
    if crc != entry.crc32 {
        return Err(Error::Zip(format!(
            "crc32 mismatch: expected {:#010x}, got {:#010x}",
            entry.crc32, crc
        )));
    }
    Ok(decompressed)
}

/// Finds the end-of-central-directory record offset by scanning backwards
/// over the maximum possible zip comment.
fn find_eocd(data: &[u8]) -> Result<usize> {
    if data.len() < EOCD_MIN_SIZE {
        return Err(Error::Zip("file too small to be a zip".into()));
    }
    let scan_start = data.len().saturating_sub(EOCD_MIN_SIZE + MAX_COMMENT_LEN);
    let mut pos = data.len() - EOCD_MIN_SIZE;
    loop {
        if u32_le(data, pos) == EOCD_SIGNATURE {
            let comment_len = u16_le(data, pos + 20) as usize;
            let expected_end = pos + EOCD_MIN_SIZE + comment_len;
            if expected_end == data.len() {
                return Ok(pos);
            }
        }
        if pos == scan_start {
            break;
        }
        pos -= 1;
    }
    Err(Error::Zip("end of central directory not found".into()))
}

fn u16_le(data: &[u8], pos: usize) -> u16 {
    u16::from_le_bytes([data[pos], data[pos + 1]])
}

fn u32_le(data: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
}

/// CRC-32 (IEEE 802.3, reflected, poly 0xEDB88320) as used by zip.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn stored_entry_with_method(name: &str, method: u16, content: &[u8]) -> Vec<u8> {
        let crc = crc32(content);
        let mut out = Vec::new();
        // Local file header, offsets per the zip spec:
        // sig(0) version(4) flags(6) method(8) time(10) date(12)
        // crc(14) comp_size(18) uncomp_size(22) name_len(26) extra_len(28).
        out.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]); // version + flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]); // time + date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(content);
        out
    }

    /// Assembles a zip with explicit methods. Each entry is
    /// `(name, method, crc32 of the *uncompressed* data, payload bytes)`.
    fn build_zip(entries: &[(&str, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        let mut count = 0u16;
        for (name, method, crc, content) in entries {
            let offset = out.len() as u32;
            out.extend(stored_entry_with_method(name, *method, content));
            // Central directory header: sig(0) version_made(4)
            // version_needed(6) flags(8) method(10) time(12) date(14)
            // crc(16) comp_size(20) uncomp_size(24) name_len(28)
            // extra_len(30) comment_len(32) disk(34) internal(36)
            // external(38) local_offset(42) name(46).
            central.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
            central.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // versions + flags
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0, 0, 0, 0]); // time + date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(content.len() as u32).to_le_bytes());
            central.extend_from_slice(&(content.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0, 0]); // extra len
            central.extend_from_slice(&[0, 0]); // comment len
            central.extend_from_slice(&[0, 0]); // disk start
            central.extend_from_slice(&[0, 0]); // internal attrs
            central.extend_from_slice(&[0, 0, 0, 0]); // external attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
            count += 1;
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]); // disk numbers
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    #[test]
    fn crc32_known_vectors() {
        // Classic check value for "123456789".
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0x0000_0000);
    }

    #[test]
    fn reads_stored_entries() {
        let zip = build_zip(&[
            ("readme.txt", 0, crc32(b"hello"), b"hello".to_vec()),
            (
                "version.json",
                0,
                crc32(br#"{"id":"26.3"}"#),
                br#"{"id":"26.3"}"#.to_vec(),
            ),
        ]);
        assert_eq!(read_entry(&zip, "readme.txt").unwrap(), b"hello");
        assert_eq!(
            read_entry(&zip, "version.json").unwrap(),
            br#"{"id":"26.3"}"#
        );
        assert!(read_entry(&zip, "missing").is_err());
    }

    #[test]
    fn reads_deflated_entries() {
        let plaintext: &[u8] = br#"{"protocol_version": 123}"#;
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(plaintext).unwrap();
        let deflated = encoder.finish().unwrap();
        let zip = build_zip(&[("version.json", 8, crc32(plaintext), deflated)]);
        assert_eq!(read_entry(&zip, "version.json").unwrap(), plaintext);
    }

    #[test]
    fn detects_crc_corruption() {
        let mut zip = build_zip(&[("version.json", 0, crc32(b"payload"), b"payload".to_vec())]);
        // Flip a byte inside the entry payload: 30-byte local header +
        // 12-byte name "version.json".
        let payload_pos = 30 + "version.json".len();
        zip[payload_pos] ^= 0xFF;
        assert!(read_entry(&zip, "version.json").is_err());
    }
}
