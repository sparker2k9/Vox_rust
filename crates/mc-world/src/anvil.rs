//! Anvil region file reader/writer (`.mca`).
//!
//! Layout (verified against a vanilla 26.3 reference world — see
//! `docs/m3-chunk-format.md`): 8 KiB header of 1024 location entries
//! (3-byte sector offset, 1-byte sector count) followed by 1024
//! timestamp entries; chunk payloads start at 4 KiB boundaries as
//! `[length: u32 BE][compression: u8][compressed NBT]` where length
//! includes the compression byte.
//!
//! Chunks are stored as named-root NBT (root name `""`), zlib-compressed
//! (type 2) by vanilla; gzip (1) and uncompressed (3) are also accepted
//! for reading. Writing always uses zlib and replaces the whole file
//! atomically (temp file + rename) so a crash can never corrupt an
//! existing region.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use mc_nbt::Value;

use crate::error::{Error, Result};

const SECTOR_SIZE: usize = 4096;
const LOCATION_TABLE_SIZE: usize = 4096;
const MAX_SECTORS: usize = 255;

/// One chunk's decompressed NBT root plus its vanilla metadata.
#[derive(Clone, Debug)]
pub struct RegionChunk {
    pub x: i32,
    pub z: i32,
    /// The full chunk compound (all vanilla fields preserved).
    pub nbt: mc_nbt::Compound,
    /// The `Timestamps` table value from the header (seconds).
    pub timestamp: u32,
}

/// An opened region file: the chunks present, keyed by (x, z) inside the
/// region.
#[derive(Clone, Debug, Default)]
pub struct RegionFile {
    pub chunks: Vec<RegionChunk>,
}

impl RegionFile {
    /// Reads all chunks from a `.mca` file.
    pub fn read(path: &Path) -> Result<RegionFile> {
        let data = std::fs::read(path).map_err(Error::Io)?;
        RegionFile::read_bytes(&data)
    }

    /// Parses a region file from raw bytes.
    pub fn read_bytes(data: &[u8]) -> Result<RegionFile> {
        if data.len() < 2 * LOCATION_TABLE_SIZE {
            return Err(Error::Region("region file smaller than the header".into()));
        }
        let mut chunks = Vec::new();
        for index in 0..1024 {
            let entry = u32::from_be_bytes([
                data[index * 4],
                data[index * 4 + 1],
                data[index * 4 + 2],
                data[index * 4 + 3],
            ]);
            let offset_sectors = (entry >> 8) as usize;
            let sector_count = (entry & 0xFF) as usize;
            if offset_sectors == 0 || sector_count == 0 {
                continue;
            }
            let offset = offset_sectors * SECTOR_SIZE;
            if offset + 5 > data.len() {
                return Err(Error::Region(format!(
                    "chunk {index} payload out of bounds (offset {offset})"
                )));
            }
            let length = u32::from_be_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]) as usize;
            if length == 0 || length > sector_count * SECTOR_SIZE {
                return Err(Error::Region(format!(
                    "chunk {index}: length {length} inconsistent with {sector_count} sectors"
                )));
            }
            let compression = data[offset + 4];
            let payload = &data[offset + 5..offset + 4 + length];
            let nbt_bytes = decompress(payload, compression)?;

            // Region chunk NBT: named root with an empty name.
            let (_name, root) = mc_nbt::read_from(&mut std::io::Cursor::new(&nbt_bytes))?;
            let mut root = root;
            let nbt = match &mut root {
                Value::Compound(nbt) => std::mem::take(nbt),
                _ => return Err(Error::Region("chunk root is not a compound".into())),
            };
            // Chunks are addressed within the region by (x & 31, z & 31).
            let index_x = (index % 32) as i32;
            let index_z = (index / 32) as i32;
            let (x, z) = match (nbt.get("xPos"), nbt.get("zPos")) {
                (Some(Value::Int(x)), Some(Value::Int(z))) => (*x, *z),
                _ => (index_x, index_z),
            };
            let timestamp = u32::from_be_bytes([
                data[LOCATION_TABLE_SIZE + index * 4],
                data[LOCATION_TABLE_SIZE + index * 4 + 1],
                data[LOCATION_TABLE_SIZE + index * 4 + 2],
                data[LOCATION_TABLE_SIZE + index * 4 + 3],
            ]);
            chunks.push(RegionChunk {
                x,
                z,
                nbt,
                timestamp,
            });
        }
        Ok(RegionFile { chunks })
    }

    /// Serializes chunks into region-file bytes (zlib compression).
    pub fn write_bytes(chunks: &[RegionChunk]) -> Result<Vec<u8>> {
        let mut payload_ranges: Vec<Option<(usize, usize)>> = vec![None; 1024];
        let mut timestamps: [Option<u32>; 1024] = [None; 1024];
        let mut body: Vec<u8> = Vec::new();
        for chunk in chunks {
            let index = chunk_slot(chunk.x, chunk.z);
            let mut nbt_bytes = Vec::new();
            mc_nbt::write_to(&mut nbt_bytes, "", &Value::Compound(chunk.nbt.clone()))?;
            let mut compressed = Vec::new();
            let mut encoder =
                flate2::write::ZlibEncoder::new(&mut compressed, flate2::Compression::default());
            encoder.write_all(&nbt_bytes)?;
            encoder.finish()?;
            let total = compressed.len() + 1;
            let sectors = total.div_ceil(SECTOR_SIZE).max(1);
            if sectors > MAX_SECTORS {
                return Err(Error::Region(format!(
                    "chunk ({},{}) needs {sectors} sectors, exceeding the limit",
                    chunk.x, chunk.z
                )));
            }
            // Sectors 0-1 are the location+timestamp tables; payloads start at sector 2.
            let start = body.len() + 2 * SECTOR_SIZE;
            payload_ranges[index] = Some((start, sectors));
            timestamps[index] = Some(chunk.timestamp);

            // The 4-byte length prefix also occupies the sectors.
            let padded_total = total + 4;
            let padding = sectors * SECTOR_SIZE - padded_total;
            body.extend_from_slice(&(total as u32).to_be_bytes());
            body.push(2); // zlib
            body.extend_from_slice(&compressed);
            body.extend(std::iter::repeat_n(0u8, padding));
        }

        let mut out = vec![0u8; 2 * LOCATION_TABLE_SIZE + body.len()];
        // Timestamp table: preserve each chunk's own timestamp when set,
        // otherwise the current wall-clock time.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        for (index, range) in payload_ranges.iter().enumerate() {
            if let Some((start, sectors)) = range {
                let entry = (((start / SECTOR_SIZE) as u32) << 8) | (*sectors as u32 & 0xFF);
                out[index * 4..index * 4 + 4].copy_from_slice(&entry.to_be_bytes());
                let stamp = timestamps[index].unwrap_or(now);
                out[LOCATION_TABLE_SIZE + index * 4..LOCATION_TABLE_SIZE + index * 4 + 4]
                    .copy_from_slice(&stamp.to_be_bytes());
            }
        }
        out[2 * LOCATION_TABLE_SIZE..2 * LOCATION_TABLE_SIZE + body.len()].copy_from_slice(&body);
        Ok(out)
    }

    /// Writes chunks to `path` atomically: serializes to a temp file in
    /// the same directory, then renames over the target. The temp file is
    /// removed if serialization or the rename fails.
    pub fn write_atomic(path: &Path, chunks: &[RegionChunk]) -> Result<()> {
        let bytes = RegionFile::write_bytes(chunks)?;
        let tmp = temp_path(path);
        if tmp.exists() {
            std::fs::remove_file(&tmp).map_err(Error::Io)?;
        }
        let result = (|| -> std::io::Result<()> {
            std::fs::write(&tmp, &bytes)?;
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        match result {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(Error::Io(e))
            }
        }
    }
}

/// Computes the temp-file path used by [`RegionFile::write_atomic`].
pub fn temp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "region.mca".to_string());
    name.push_str(".tmp");
    path.with_file_name(name)
}

fn chunk_slot(x: i32, z: i32) -> usize {
    ((x & 31) as usize) + ((z & 31) as usize) * 32
}

fn decompress(payload: &[u8], compression: u8) -> Result<Vec<u8>> {
    match compression {
        1 => {
            let mut out = Vec::new();
            let mut decoder = flate2::read::GzDecoder::new(payload);
            decoder
                .read_to_end(&mut out)
                .map_err(|e| Error::Region(format!("gzip chunk: {e}")))?;
            Ok(out)
        }
        2 => {
            let mut out = Vec::new();
            let mut decoder = flate2::read::ZlibDecoder::new(payload);
            decoder
                .read_to_end(&mut out)
                .map_err(|e| Error::Region(format!("zlib chunk: {e}")))?;
            Ok(out)
        }
        3 => Ok(payload.to_vec()),
        other => Err(Error::Region(format!(
            "unsupported region compression type {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_chunk(x: i32, z: i32, marker: i32) -> RegionChunk {
        let mut nbt = mc_nbt::Compound::new();
        nbt.insert("xPos", Value::Int(x));
        nbt.insert("zPos", Value::Int(z));
        nbt.insert("marker", Value::Int(marker));
        nbt.insert("Status", Value::String("minecraft:full".to_string()));
        RegionChunk {
            x,
            z,
            nbt,
            timestamp: 1700000000,
        }
    }

    #[test]
    fn write_read_round_trip() {
        let chunks = vec![
            sample_chunk(0, 0, 1),
            sample_chunk(5, 9, 2),
            sample_chunk(-3, 17, 3),
        ];
        let bytes = RegionFile::write_bytes(&chunks).expect("serialize");
        let file = RegionFile::read_bytes(&bytes).expect("parse");
        assert_eq!(file.chunks.len(), 3);
        for chunk in &chunks {
            let back = file
                .chunks
                .iter()
                .find(|c| c.x == chunk.x && c.z == chunk.z)
                .expect("chunk present");
            assert_eq!(back.nbt.get("marker"), chunk.nbt.get("marker"));
            assert_eq!(back.timestamp, chunk.timestamp);
        }
        // Sector alignment: payloads start at 4 KiB boundaries.
        let index0 = chunk_slot(0, 0) * 4;
        let entry = u32::from_be_bytes([
            bytes[index0],
            bytes[index0 + 1],
            bytes[index0 + 2],
            bytes[index0 + 3],
        ]);
        assert_eq!((entry as usize >> 8) * SECTOR_SIZE, 2 * SECTOR_SIZE);
    }

    #[test]
    fn header_is_exactly_two_tables() {
        let bytes = RegionFile::write_bytes(&[sample_chunk(0, 0, 7)]).expect("serialize");
        // The first payload starts after both header tables (sector 2).
        let first_entry = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert_eq!((first_entry >> 8) as usize * SECTOR_SIZE, 2 * SECTOR_SIZE);
        // Unwritten entries (location and timestamp) are zero.
        assert_eq!(&bytes[400..408], &[0u8; 8]);
        assert_eq!(&bytes[4096 + 400..4096 + 408], &[0u8; 8]);
    }
}
