//! Incremental, compression-aware packet framing.
//!
//! The wire format has two modes:
//!
//! * Uncompressed: `[length: VarInt][packet data]` where the length
//!   covers the packet id VarInt plus the body.
//! * Compressed (after the login-state Set Compression packet):
//!   `[packet length: VarInt][data length: VarInt][data]` where
//!   `data` is zlib-compressed when the uncompressed size is at or above
//!   the threshold, and stored raw (with `data length = 0`) otherwise.
//!   `packet length` covers the `data length` VarInt plus `data`.
//!
//! Size caps mirror the vanilla rules: the frame length VarInt is capped
//! at 2^21 − 1 in both modes, and the decompressed size in compressed
//! mode at 2^23.
//!
//! `FrameCodec` is a pull parser: feed raw socket bytes with
//! [`FrameCodec::push_bytes`], then drain complete frames with
//! [`FrameCodec::next_frame`]. This keeps it usable from sync tests,
//! the async server, the capture proxy, and the bot unchanged.

use std::io::{Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use mc_core::varint;

use crate::error::{Error, Result};
use crate::framing::PacketFrame;

/// Maximum frame length (everything after the length VarInt), which the
/// format caps at 3 VarInt bytes (2^21 − 1) in both modes.
pub const MAX_PACKET_LEN: i32 = 2_097_151;
/// Maximum decompressed packet size in compressed mode (2^23), as the
/// vanilla server enforces for serverbound packets.
pub const MAX_DECOMPRESSED_PACKET: i32 = 8_388_608;

/// Incremental frame decoder/encoder for one connection direction pair
/// (compression state is per-connection and shared by both directions).
#[derive(Debug)]
pub struct FrameCodec {
    /// The compression threshold, or `None` before Set Compression.
    pub compression_threshold: Option<u32>,
    buffer: Vec<u8>,
}

impl Default for FrameCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameCodec {
    /// Creates a codec starting in uncompressed mode.
    pub fn new() -> Self {
        FrameCodec {
            compression_threshold: None,
            buffer: Vec::new(),
        }
    }

    /// Enables compression with the given threshold (from the login
    /// state's Set Compression packet). A threshold of 0 means "compress
    /// everything".
    pub fn set_compression(&mut self, threshold: i32) {
        self.compression_threshold = Some(u32::try_from(threshold).unwrap_or(u32::MAX));
    }

    /// Appends raw bytes received from the socket.
    pub fn push_bytes(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Buffered bytes not yet decoded into a frame.
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }

    /// Pulls the next complete frame, if one is buffered.
    pub fn next_frame(&mut self) -> Result<Option<PacketFrame>> {
        let Some((frame, consumed)) = self.try_parse()? else {
            return Ok(None);
        };
        self.buffer.drain(..consumed);
        Ok(Some(frame))
    }

    fn try_parse(&mut self) -> Result<Option<(PacketFrame, usize)>> {
        let (packet_len, prefix_len) = match varint::decode_varint(&self.buffer) {
            Ok(v) => v,
            Err(varint::DecodeError::Incomplete) => return Ok(None),
            Err(varint::DecodeError::TooLarge) => return Err(Error::VarIntTooLong),
        };
        if packet_len < 0 {
            return Err(Error::PacketTooLarge {
                len: packet_len,
                max: 0,
            });
        }
        // The frame length cap is the same in both modes (2^21 - 1).
        if packet_len > MAX_PACKET_LEN {
            return Err(Error::PacketTooLarge {
                len: packet_len,
                max: MAX_PACKET_LEN,
            });
        }
        let total = prefix_len + packet_len as usize;
        if self.buffer.len() < total {
            return Ok(None);
        }

        if self.compression_threshold.is_some() {
            let mut cursor = prefix_len;
            let (data_len, data_len_size) = varint::decode_varint(&self.buffer[cursor..])?;
            cursor += data_len_size;
            if !(0..=MAX_DECOMPRESSED_PACKET).contains(&data_len) {
                return Err(Error::PacketTooLarge {
                    len: data_len,
                    max: MAX_DECOMPRESSED_PACKET,
                });
            }
            let data = &self.buffer[cursor..total];
            let payload = if data_len == 0 {
                data.to_vec()
            } else {
                decompress(data, data_len as usize)?
            };
            let (id, id_len) = varint::decode_varint(&payload)?;
            Ok(Some((
                PacketFrame {
                    id,
                    body: payload[id_len..].to_vec(),
                },
                total,
            )))
        } else {
            let payload = &self.buffer[prefix_len..total];
            let (id, id_len) = varint::decode_varint(payload)?;
            Ok(Some((
                PacketFrame {
                    id,
                    body: payload[id_len..].to_vec(),
                },
                total,
            )))
        }
    }

    /// Encodes a frame under the codec's current compression mode.
    pub fn encode(&self, frame: &PacketFrame) -> Result<Vec<u8>> {
        let mut payload = Vec::with_capacity(varint::varint_len(frame.id) + frame.body.len());
        varint::write_varint(&mut payload, frame.id);
        payload.extend_from_slice(&frame.body);

        let mut out = Vec::new();
        match self.compression_threshold {
            None => {
                if payload.len() as i64 > MAX_PACKET_LEN as i64 {
                    return Err(Error::PacketTooLarge {
                        len: payload.len() as i32,
                        max: MAX_PACKET_LEN,
                    });
                }
                varint::write_varint(&mut out, payload.len() as i32);
                out.extend_from_slice(&payload);
            }
            // At or above the threshold: zlib-compressed with the
            // uncompressed size declared.
            Some(threshold) if payload.len() as u32 >= threshold => {
                let compressed = compress(&payload)?;
                let packet_len = varint::varint_len(payload.len() as i32) + compressed.len();
                varint::write_varint(&mut out, packet_len as i32);
                varint::write_varint(&mut out, payload.len() as i32);
                out.extend_from_slice(&compressed);
            }
            // Below the threshold: stored raw with a zero data length.
            Some(_) => {
                let packet_len = 1 + payload.len(); // data_len varint is one byte (0)
                varint::write_varint(&mut out, packet_len as i32);
                varint::write_varint(&mut out, 0);
                out.extend_from_slice(&payload);
            }
        }
        Ok(out)
    }
}

fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .map_err(|e| Error::Decompression(format!("compress failed: {e}")))?;
    encoder
        .finish()
        .map_err(|e| Error::Decompression(format!("compress finish failed: {e}")))
}

fn decompress(data: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::with_capacity(expected_len);
    decoder
        .read_to_end(&mut out)
        .map_err(|e| Error::Decompression(format!("decompress failed: {e}")))?;
    if out.len() != expected_len {
        return Err(Error::Decompression(format!(
            "decompressed to {} bytes, declared {expected_len}",
            out.len()
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: i32, body: &[u8]) -> PacketFrame {
        PacketFrame::new(id, body)
    }

    #[test]
    fn uncompressed_round_trip_incremental() {
        let mut codec = FrameCodec::new();
        let f = frame(0x05, b"hello");
        let bytes = codec.encode(&f).unwrap();
        // Feed one byte at a time: the pull parser must tolerate it.
        for b in &bytes {
            codec.push_bytes(std::slice::from_ref(b));
        }
        assert_eq!(codec.next_frame().unwrap(), Some(f));
        assert_eq!(codec.next_frame().unwrap(), None);
    }

    #[test]
    fn compressed_round_trip_threshold_boundary() {
        let mut codec = FrameCodec::new();
        codec.set_compression(16);

        // Below threshold: stored raw with data_len = 0.
        let small = frame(0x01, b"tiny");
        let small_bytes = codec.encode(&small).unwrap();
        // Above threshold: zlib.
        let big = frame(0x02, &[0xAB; 100]);

        codec.push_bytes(&codec.encode(&small).unwrap());
        codec.push_bytes(&codec.encode(&big).unwrap());
        assert_eq!(codec.next_frame().unwrap(), Some(small));
        assert_eq!(codec.next_frame().unwrap(), Some(big));
        assert_eq!(codec.next_frame().unwrap(), None);

        // Envelope shape: small frame is [packet_len][data_len=0][payload].
        assert_eq!(small_bytes[1], 0x00);
        assert_eq!(small_bytes[2], 0x01); // packet id
    }

    #[test]
    fn mode_switch_mid_stream() {
        // Bytes sent before Set Compression are uncompressed; after it,
        // compressed. One codec instance handles both.
        let mut rx = FrameCodec::new();
        let mut tx = FrameCodec::new();

        let login_success = frame(0x02, b"success");
        rx.push_bytes(&tx.encode(&login_success).unwrap());
        assert_eq!(rx.next_frame().unwrap(), Some(login_success));

        tx.set_compression(256);
        rx.set_compression(256);
        let later = frame(0x07, vec![7u8; 300].as_slice());
        rx.push_bytes(&tx.encode(&later).unwrap());
        assert_eq!(rx.next_frame().unwrap(), Some(later));
    }

    #[test]
    fn oversized_packets_rejected() {
        let mut codec = FrameCodec::new();
        let mut bytes = Vec::new();
        varint::write_varint(&mut bytes, MAX_PACKET_LEN + 1);
        codec.push_bytes(&bytes);
        assert!(matches!(
            codec.next_frame(),
            Err(Error::PacketTooLarge { .. })
        ));
    }

    #[test]
    fn truncated_decompression_rejected() {
        let mut codec = FrameCodec::new();
        codec.set_compression(4);
        let mut bytes = Vec::new();
        // packet_len = 10 covers data_len varint (1 byte) + 9 bytes of
        // data that is not valid zlib.
        varint::write_varint(&mut bytes, 10);
        varint::write_varint(&mut bytes, 100); // claims 100 uncompressed bytes
        bytes.extend_from_slice(&[0x78, 0x9c, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        codec.push_bytes(&bytes);
        assert!(codec.next_frame().is_err());
    }
}
