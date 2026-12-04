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

    /// Reads one value of `tag` at `depth`.
    ///
    /// This is iterative: container nesting is tracked on an explicit heap
    /// stack rather than the call stack, so hostile input at the depth limit
    /// produces a clean [`Error::DepthExceeded`] instead of overflowing the
    /// thread stack. The depth check happens before descending, so the call
    /// stack never grows with nesting at all.
    fn payload(&mut self, tag: TagId, depth: u32) -> Result<Value> {
        let mut stack: Vec<Frame> = Vec::new();
        let mut tag = tag;
        let mut depth = depth;
        'outer: loop {
            // Parse one value. Containers push a frame and descend; everything
            // else produces a value that we then attach to the parent frame.
            let mut value = match tag {
                TagId::Byte => Value::Byte(self.i8()?),
                TagId::Short => Value::Short(self.i16()?),
                TagId::Int => Value::Int(self.i32()?),
                TagId::Long => Value::Long(self.i64()?),
                TagId::Float => Value::Float(self.f32()?),
                TagId::Double => Value::Double(self.f64()?),
                TagId::ByteArray => Value::ByteArray(self.byte_array()?),
                TagId::String => Value::String(self.string()?),
                TagId::IntArray => Value::IntArray(self.int_array()?),
                TagId::LongArray => Value::LongArray(self.long_array()?),
                TagId::List => {
                    let child_depth = depth + 1;
                    if child_depth > MAX_DEPTH {
                        return Err(Error::DepthExceeded);
                    }
                    let elem_tag = TagId::from_u8(self.u8()?)?;
                    let len = self.length()?;
                    if len == 0 {
                        Value::List {
                            tag: elem_tag,
                            values: Vec::new(),
                        }
                    } else {
                        stack.push(Frame::List {
                            tag: elem_tag,
                            values: Vec::new(),
                            remaining: len,
                            child_depth,
                        });
                        tag = elem_tag;
                        depth = child_depth;
                        continue 'outer;
                    }
                }
                TagId::Compound => {
                    let child_depth = depth + 1;
                    if child_depth > MAX_DEPTH {
                        return Err(Error::DepthExceeded);
                    }
                    let raw = self.u8()?;
                    if raw == 0 {
                        Value::Compound(Compound::new())
                    } else {
                        let child_tag = TagId::from_u8(raw)?;
                        let name = self.string()?;
                        stack.push(Frame::Compound {
                            entries: Vec::new(),
                            pending_name: Some(name),
                            child_depth,
                        });
                        tag = child_tag;
                        depth = child_depth;
                        continue 'outer;
                    }
                }
                // TAG_End is only valid as a list element-type marker for empty
                // lists and as the compound terminator, both handled by callers.
                TagId::End => return Err(Error::UnexpectedTagId(0)),
            };

            // Attach the completed `value` to its parent, popping frames that
            // are now complete.
            loop {
                match stack.last_mut() {
                    None => return Ok(value),
                    Some(Frame::List {
                        tag: frame_tag,
                        values,
                        remaining,
                        child_depth: frame_child_depth,
                    }) => {
                        values.push(value);
                        *remaining -= 1;
                        if *remaining > 0 {
                            tag = *frame_tag;
                            depth = *frame_child_depth;
                            continue 'outer;
                        }
                    }
                    Some(Frame::Compound {
                        entries,
                        pending_name,
                        child_depth: frame_child_depth,
                    }) => {
                        let name = pending_name.take().expect("pending compound name");
                        entries.push((name, value));
                        let raw = self.u8()?;
                        if raw != 0 {
                            let child_tag = TagId::from_u8(raw)?;
                            let name = self.string()?;
                            *pending_name = Some(name);
                            tag = child_tag;
                            depth = *frame_child_depth;
                            continue 'outer;
                        }
                    }
                }
                // The frame is complete: pop it and keep attaching.
                let frame = stack.pop().expect("frame just inspected");
                value = match frame {
                    Frame::List { tag, values, .. } => Value::List { tag, values },
                    Frame::Compound { entries, .. } => {
                        Value::Compound(Compound::from_entries(entries))
                    }
                };
            }
        }
    }
}

/// An in-progress container on the reader's explicit stack.
enum Frame {
    List {
        tag: TagId,
        values: Vec<Value>,
        remaining: usize,
        child_depth: u32,
    },
    Compound {
        entries: Vec<(String, Value)>,
        pending_name: Option<String>,
        child_depth: u32,
    },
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
