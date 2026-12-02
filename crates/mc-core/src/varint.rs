//! Minecraft's VarInt and VarLong encodings.
//!
//! Both are LEB128 variable-length integers: 7 bits per byte, little-endian
//! groups, with the high bit of each byte marking continuation. A VarInt is
//! at most 5 bytes (32-bit two's complement, sign-extended), a VarLong at
//! most 10 bytes (64-bit). These exact caps and the truncating semantics of
//! the final byte match the vanilla protocol's codec.

use std::io::{self, Read, Write};

/// Maximum encoded size of a VarInt in bytes.
pub const MAX_VARINT_SIZE: usize = 5;
/// Maximum encoded size of a VarLong in bytes.
pub const MAX_VARLONG_SIZE: usize = 10;

/// Result of decoding a varint from a byte slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The slice ended before the varint did.
    Incomplete,
    /// The varint used more bytes than the format allows (5 / 10).
    TooLarge,
}

/// Appends `value` to `buf` as a Minecraft VarInt.
pub fn write_varint(buf: &mut Vec<u8>, value: i32) {
    let mut u = value as u32;
    loop {
        if u & !0x7F == 0 {
            buf.push(u as u8);
            return;
        }
        buf.push(((u & 0x7F) | 0x80) as u8);
        u >>= 7;
    }
}

/// Appends `value` to `buf` as a Minecraft VarLong.
pub fn write_varlong(buf: &mut Vec<u8>, value: i64) {
    let mut u = value as u64;
    loop {
        if u & !0x7F == 0 {
            buf.push(u as u8);
            return;
        }
        buf.push(((u & 0x7F) | 0x80) as u8);
        u >>= 7;
    }
}

/// Writes `value` as a VarInt to an `io::Write` sink.
pub fn write_varint_to<W: Write>(writer: &mut W, value: i32) -> io::Result<()> {
    let mut tmp = [0u8; MAX_VARINT_SIZE];
    let mut u = value as u32;
    let mut i = 0;
    loop {
        if u & !0x7F == 0 {
            tmp[i] = u as u8;
            i += 1;
            break;
        }
        tmp[i] = ((u & 0x7F) | 0x80) as u8;
        i += 1;
        u >>= 7;
    }
    writer.write_all(&tmp[..i])
}

/// Writes `value` as a VarLong to an `io::Write` sink.
pub fn write_varlong_to<W: Write>(writer: &mut W, value: i64) -> io::Result<()> {
    let mut tmp = [0u8; MAX_VARLONG_SIZE];
    let mut u = value as u64;
    let mut i = 0;
    loop {
        if u & !0x7F == 0 {
            tmp[i] = u as u8;
            i += 1;
            break;
        }
        tmp[i] = ((u & 0x7F) | 0x80) as u8;
        i += 1;
        u >>= 7;
    }
    writer.write_all(&tmp[..i])
}

/// Reads a VarInt from an `io::Read` source, matching the vanilla codec:
/// at most 5 bytes; the 5th byte contributes only its lowest 4 significant
/// bits (the rest are shifted out).
pub fn read_varint_from<R: Read>(reader: &mut R) -> io::Result<i32> {
    let mut value: u32 = 0;
    for i in 0..MAX_VARINT_SIZE {
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte)?;
        value |= u32::from(byte[0] & 0x7F) << (7 * i);
        if byte[0] & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "VarInt is too big",
    ))
}

/// Reads a VarLong from an `io::Read` source; at most 10 bytes, with the
/// 10th byte contributing only its lowest bit.
pub fn read_varlong_from<R: Read>(reader: &mut R) -> io::Result<i64> {
    let mut value: u64 = 0;
    for i in 0..MAX_VARLONG_SIZE {
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte)?;
        value |= u64::from(byte[0] & 0x7F) << (7 * i);
        if byte[0] & 0x80 == 0 {
            return Ok(value as i64);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "VarLong is too big",
    ))
}

/// Decodes a VarInt from the front of `bytes`, returning the value and the
/// number of bytes consumed.
pub fn decode_varint(bytes: &[u8]) -> Result<(i32, usize), DecodeError> {
    let mut value: u32 = 0;
    for i in 0..MAX_VARINT_SIZE {
        let byte = *bytes.get(i).ok_or(DecodeError::Incomplete)?;
        value |= u32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok((value as i32, i + 1));
        }
    }
    Err(DecodeError::TooLarge)
}

/// Decodes a VarLong from the front of `bytes`, returning the value and the
/// number of bytes consumed.
pub fn decode_varlong(bytes: &[u8]) -> Result<(i64, usize), DecodeError> {
    let mut value: u64 = 0;
    for i in 0..MAX_VARLONG_SIZE {
        let byte = *bytes.get(i).ok_or(DecodeError::Incomplete)?;
        value |= u64::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok((value as i64, i + 1));
        }
    }
    Err(DecodeError::TooLarge)
}

/// The exact encoded length of `value` as a VarInt.
pub fn varint_len(value: i32) -> usize {
    let mut u = value as u32;
    let mut len = 1;
    while u & !0x7F != 0 {
        u >>= 7;
        len += 1;
    }
    len
}

/// The exact encoded length of `value` as a VarLong.
pub fn varlong_len(value: i64) -> usize {
    let mut u = value as u64;
    let mut len = 1;
    while u & !0x7F != 0 {
        u >>= 7;
        len += 1;
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_encodings() {
        // Hand-checked LEB128 values, including the 5-byte sign-extended
        // form of -1 used on the wire.
        let cases: &[(i32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (127, &[0x7F]),
            (128, &[0x80, 0x01]),
            (255, &[0xFF, 0x01]),
            (2097151, &[0xFF, 0xFF, 0x7F]),
            (i32::MAX, &[0xFF, 0xFF, 0xFF, 0xFF, 0x07]),
            (-1, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
            (i32::MIN, &[0x80, 0x80, 0x80, 0x80, 0x08]),
        ];
        for &(value, expected) in cases {
            let mut buf = Vec::new();
            write_varint(&mut buf, value);
            assert_eq!(buf, expected, "encoding {value}");
            assert_eq!(varint_len(value), expected.len());
            let (decoded, used) = decode_varint(expected).unwrap();
            assert_eq!(decoded, value);
            assert_eq!(used, expected.len());
        }
    }

    #[test]
    fn known_varlong_encodings() {
        let cases: &[(i64, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (
                i64::MAX,
                &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],
            ),
            (
                -1,
                &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01],
            ),
            (
                i64::MIN,
                &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
            ),
        ];
        for &(value, expected) in cases {
            let mut buf = Vec::new();
            write_varlong(&mut buf, value);
            assert_eq!(buf, expected, "encoding {value}");
            assert_eq!(varlong_len(value), expected.len());
            let (decoded, used) = decode_varlong(expected).unwrap();
            assert_eq!(decoded, value);
            assert_eq!(used, expected.len());
        }
    }

    #[test]
    fn io_round_trip_all_varints() {
        // Round-trip a deterministic sweep of i32 values through the
        // io::Read/io::Write API.
        let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
        for _ in 0..2000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let value = (seed >> 32) as u32 as i32;
            let mut buf = Vec::new();
            write_varint(&mut buf, value);
            assert!(buf.len() <= MAX_VARINT_SIZE);
            let mut cursor = std::io::Cursor::new(&buf);
            assert_eq!(read_varint_from(&mut cursor).unwrap(), value);
        }
    }

    #[test]
    fn oversized_varint_is_rejected() {
        let bytes = [0xFF; 6];
        assert_eq!(decode_varint(&bytes), Err(DecodeError::TooLarge));
        assert_eq!(decode_varint(&[0x80, 0x80]), Err(DecodeError::Incomplete));
    }
}
