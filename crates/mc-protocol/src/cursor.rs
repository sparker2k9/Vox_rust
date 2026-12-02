//! Primitive packet readers and writers over in-memory buffers.
//!
//! These are the field-level codecs shared by every packet definition:
//! VarInt/VarLong, strings, and fixed-width integers, all matching the
//! vanilla protocol's semantics (sign-extended LEB128, u16-length UTF-8
//! strings, big-endian fixed widths).

use std::io::{self, Read};

use mc_core::varint;

/// Reader over a packet payload.
#[derive(Clone, Debug)]
pub struct PacketCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Read for PacketCursor<'a> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.remaining().min(buf.len());
        buf[..n].copy_from_slice(self.take(n)?);
        Ok(n)
    }
}

impl<'a> PacketCursor<'a> {
    /// Wraps a payload slice.
    pub fn new(data: &'a [u8]) -> Self {
        PacketCursor { data, pos: 0 }
    }

    /// Bytes remaining.
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Whether all bytes were consumed.
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "packet payload truncated",
            ));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// Reads one byte.
    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// Reads a boolean (0 = false, anything else = true).
    pub fn bool(&mut self) -> io::Result<bool> {
        Ok(self.u8()? != 0)
    }

    /// Reads a big-endian i8.
    pub fn i8(&mut self) -> io::Result<i8> {
        Ok(self.u8()? as i8)
    }

    /// Reads a big-endian u16.
    pub fn u16(&mut self) -> io::Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    /// Reads a big-endian i16.
    pub fn i16(&mut self) -> io::Result<i16> {
        Ok(self.u16()? as i16)
    }

    /// Reads a big-endian u32.
    pub fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a big-endian i32.
    pub fn i32(&mut self) -> io::Result<i32> {
        Ok(self.u32()? as i32)
    }

    /// Reads a big-endian u64.
    pub fn u64(&mut self) -> io::Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a big-endian i64.
    pub fn i64(&mut self) -> io::Result<i64> {
        Ok(self.u64()? as i64)
    }

    /// Reads a big-endian f32.
    pub fn f32(&mut self) -> io::Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    /// Reads a big-endian f64.
    pub fn f64(&mut self) -> io::Result<f64> {
        Ok(f64::from_bits(self.u64()?))
    }

    /// Reads a VarInt.
    pub fn varint(&mut self) -> io::Result<i32> {
        let mut value: u32 = 0;
        for i in 0..varint::MAX_VARINT_SIZE {
            let byte = self.u8()?;
            value |= u32::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "VarInt is too big",
        ))
    }

    /// Reads a VarLong.
    pub fn varlong(&mut self) -> io::Result<i64> {
        let mut value: u64 = 0;
        for i in 0..varint::MAX_VARLONG_SIZE {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value as i64);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "VarLong is too big",
        ))
    }

    /// Reads a length-prefixed UTF-8 string (VarInt length, u32 bytes).
    pub fn string(&mut self) -> io::Result<String> {
        let len = self.varint()?;
        if len < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "negative string length",
            ));
        }
        let bytes = self.take(len as usize)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"))
    }

    /// Reads `n` raw bytes.
    pub fn bytes(&mut self, n: usize) -> io::Result<&'a [u8]> {
        self.take(n)
    }

    /// Reads all remaining bytes.
    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.data[self.pos..];
        self.pos = self.data.len();
        out
    }
}

/// Writer building a packet payload.
#[derive(Clone, Debug, Default)]
pub struct PacketWriter {
    buf: Vec<u8>,
}

impl PacketWriter {
    /// Creates an empty writer.
    pub fn new() -> Self {
        PacketWriter { buf: Vec::new() }
    }

    /// Writes one byte.
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    /// Writes a boolean as 0/1.
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }

    /// Writes a big-endian i8.
    pub fn i8(&mut self, v: i8) -> &mut Self {
        self.u8(v as u8)
    }

    /// Writes a big-endian u16.
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes a big-endian i16.
    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.u16(v as u16)
    }

    /// Writes a big-endian u32.
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes a big-endian i32.
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.u32(v as u32)
    }

    /// Writes a big-endian u64.
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes a big-endian i64.
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.u64(v as u64)
    }

    /// Writes a big-endian f32.
    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.u32(v.to_bits())
    }

    /// Writes a big-endian f64.
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.u64(v.to_bits())
    }

    /// Writes a VarInt.
    pub fn varint(&mut self, v: i32) -> &mut Self {
        varint::write_varint(&mut self.buf, v);
        self
    }

    /// Writes a VarLong.
    pub fn varlong(&mut self, v: i64) -> &mut Self {
        varint::write_varlong(&mut self.buf, v);
        self
    }

    /// Writes a length-prefixed UTF-8 string (VarInt length, bytes).
    pub fn string(&mut self, s: &str) -> &mut Self {
        self.varint(s.len() as i32);
        self.buf.extend_from_slice(s.as_bytes());
        self
    }

    /// Writes raw bytes.
    pub fn bytes(&mut self, data: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(data);
        self
    }

    /// Appends another writer's output.
    pub fn writer(&mut self, other: PacketWriter) -> &mut Self {
        self.buf.extend_from_slice(&other.buf);
        self
    }

    /// The accumulated payload.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_scalars() {
        let mut w = PacketWriter::new();
        w.bool(true).i8(-5).u16(0xBEEF).i32(-123456).i64(-1);
        w.f32(-0.5).f64(3.5).varint(-1).varlong(i64::MIN);
        w.string("héllo §a").bytes(&[9, 9, 9]);

        let payload = w.finish();
        let mut c = PacketCursor::new(&payload);
        assert!(c.bool().unwrap());
        assert_eq!(c.i8().unwrap(), -5);
        assert_eq!(c.u16().unwrap(), 0xBEEF);
        assert_eq!(c.i32().unwrap(), -123456);
        assert_eq!(c.i64().unwrap(), -1);
        assert_eq!(c.f32().unwrap(), -0.5);
        assert_eq!(c.f64().unwrap(), 3.5);
        assert_eq!(c.varint().unwrap(), -1);
        assert_eq!(c.varlong().unwrap(), i64::MIN);
        assert_eq!(c.string().unwrap(), "héllo §a");
        assert_eq!(PacketCursor::bytes(&mut c, 3).unwrap(), &[9, 9, 9]);
        assert!(c.is_empty());
    }

    #[test]
    fn truncated_reads_error() {
        let mut c = PacketCursor::new(&[0x01]);
        assert!(c.u32().is_err());
        assert!(c.string().is_err());
    }

    #[test]
    fn string_length_is_varint_not_u16() {
        let mut w = PacketWriter::new();
        w.string("ab");
        // VarInt len 2, then the two bytes.
        assert_eq!(w.finish(), vec![0x02, b'a', b'b']);
    }
}
