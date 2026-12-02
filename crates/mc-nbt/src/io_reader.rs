//! The NBT reader: decodes big-endian binary data into [`Value`]s.
//!
//! Mirrors the vanilla decoder's behavior: named root tag, homogeneous
//! typed lists, depth limit of 512, negative array lengths rejected,
//! modified UTF-8 strings.

use std::io::Read;

use crate::modified_utf8;
use crate::{Compound, Error, Result, TagId, Value, MAX_DEPTH};

/// Chunk size used when reading array payloads, so a hostile length
/// prefix cannot trigger a huge single allocation.
const READ_CHUNK: usize = 64 * 1024;

pub(crate) struct Reader<'a, R: Read> {
    inner: &'a mut R,
}

impl<'a, R: Read> Reader<'a, R> {
    pub(crate) fn new(inner: &'a mut R) -> Self {
        Reader { inner }
    }

    fn exact<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut buf = [0u8; N];
        self.inner.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.exact::<1>()?[0])
    }

    fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.exact::<2>()?))
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.exact::<2>()?))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.exact::<4>()?))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.exact::<8>()?))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(u32::from_be_bytes(self.exact::<4>()?)))
    }

    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(u64::from_be_bytes(self.exact::<8>()?)))
    }

    fn string(&mut self) -> Result<String> {
        let len = self.u16()? as usize;
        let mut bytes = Vec::with_capacity(len);
        read_chunked(&mut self.inner, len, &mut bytes)?;
        modified_utf8::decode(&bytes)
    }

    /// Reads `len` raw bytes, appending to `out` in chunks.
    fn read_chunked_bytes(&mut self, len: usize, out: &mut Vec<u8>) -> Result<()> {
        read_chunked(&mut self.inner, len, out)
    }

    fn byte_array(&mut self) -> Result<Vec<i8>> {
        let len = self.length()?;
        let mut bytes = Vec::new();
        self.read_chunked_bytes(len, &mut bytes)?;
        Ok(bytes.into_iter().map(|b| b as i8).collect())
    }

    fn int_array(&mut self) -> Result<Vec<i32>> {
        let len = self.length()?;
        let mut raw = Vec::new();
        self.read_chunked_bytes(len * 4, &mut raw)?;
        Ok(raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| i32::from_be_bytes(*c))
            .collect())
    }

    fn long_array(&mut self) -> Result<Vec<i64>> {
        let len = self.length()?;
        let mut raw = Vec::new();
        self.read_chunked_bytes(len * 8, &mut raw)?;
        Ok(raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| i64::from_be_bytes(*c))
            .collect())
    }

    fn length(&mut self) -> Result<usize> {
        let len = self.i32()?;
        if len < 0 {
            return Err(Error::NegativeLength(len));
        }
        Ok(len as usize)
    }

    /// Reads a named root tag: type byte, name, payload. A root `TAG_End`
    /// (which the vanilla reader also special-cases to an empty tag) is
    /// rejected because files never use it and there is no `End` value.
    pub(crate) fn read_named_value(&mut self) -> Result<(String, Value)> {
        let raw = self.u8()?;
        let tag = TagId::from_u8(raw)?;
        if tag == TagId::End {
            return Err(Error::UnexpectedTagId(raw));
        }
        let name = self.string()?;
        let value = self.payload(tag, 0)?;
        Ok((name, value))
    }

    /// Reads an unnamed root tag (network NBT): type byte, payload.
    pub(crate) fn read_unnamed_value(&mut self, depth: u32) -> Result<Value> {
        let raw = self.u8()?;
        let tag = TagId::from_u8(raw)?;
        if tag == TagId::End {
            return Err(Error::UnexpectedTagId(raw));
        }
        self.payload(tag, depth)
    }

    fn payload(&mut self, tag: TagId, depth: u32) -> Result<Value> {
        match tag {
            TagId::Byte => Ok(Value::Byte(self.i8()?)),
            TagId::Short => Ok(Value::Short(self.i16()?)),
            TagId::Int => Ok(Value::Int(self.i32()?)),
            TagId::Long => Ok(Value::Long(self.i64()?)),
            TagId::Float => Ok(Value::Float(self.f32()?)),
            TagId::Double => Ok(Value::Double(self.f64()?)),
            TagId::ByteArray => Ok(Value::ByteArray(self.byte_array()?)),
            TagId::String => Ok(Value::String(self.string()?)),
            TagId::List => self.list(depth),
            TagId::Compound => self.compound(depth),
            TagId::IntArray => Ok(Value::IntArray(self.int_array()?)),
            TagId::LongArray => Ok(Value::LongArray(self.long_array()?)),
            // TAG_End is only valid as a list element-type marker for empty
            // lists and as the compound terminator, both handled by their
            // callers.
            TagId::End => Err(Error::UnexpectedTagId(0)),
        }
    }

    fn list(&mut self, depth: u32) -> Result<Value> {
        let child_depth = depth + 1;
        if child_depth > MAX_DEPTH {
            return Err(Error::DepthExceeded);
        }
        let elem_tag = TagId::from_u8(self.u8()?)?;
        let len = self.length()?;
        let mut values = Vec::with_capacity(len.min(READ_CHUNK));
        for _ in 0..len {
            values.push(self.payload(elem_tag, child_depth)?);
        }
        Ok(Value::List {
            tag: elem_tag,
            values,
        })
    }

    fn compound(&mut self, depth: u32) -> Result<Value> {
        let child_depth = depth + 1;
        if child_depth > MAX_DEPTH {
            return Err(Error::DepthExceeded);
        }
        let mut entries = Vec::new();
        loop {
            let raw = self.u8()?;
            if raw == 0 {
                return Ok(Value::Compound(Compound::from_entries(entries)));
            }
            let tag = TagId::from_u8(raw)?;
            let name = self.string()?;
            let value = self.payload(tag, child_depth)?;
            entries.push((name, value));
        }
    }
}

fn read_chunked<R: Read>(reader: &mut R, len: usize, out: &mut Vec<u8>) -> Result<()> {
    out.reserve(len.min(READ_CHUNK));
    let mut remaining = len;
    let mut chunk = [0u8; READ_CHUNK];
    while remaining > 0 {
        let take = remaining.min(READ_CHUNK);
        reader.read_exact(&mut chunk[..take])?;
        out.extend_from_slice(&chunk[..take]);
        remaining -= take;
    }
    Ok(())
}
