//! The NBT writer: serializes [`Value`]s to big-endian binary data.
//!
//! Mirrors the vanilla encoder: named root tag, list element type written
//! even for empty lists (using the declared tag, which may be `TAG_End`
//! for the empty lists older versions produce), modified UTF-8 strings
//! with the 65535-byte limit Java's writeUTF enforces.

use std::io::Write;

use crate::modified_utf8;
use crate::{Result, Value};

pub(crate) struct Writer<'a, W: Write> {
    inner: &'a mut W,
}

impl<'a, W: Write> Writer<'a, W> {
    pub(crate) fn new(inner: &'a mut W) -> Self {
        Writer { inner }
    }

    fn u8(&mut self, v: u8) -> Result<()> {
        self.inner.write_all(&[v])?;
        Ok(())
    }

    fn i8(&mut self, v: i8) -> Result<()> {
        self.u8(v as u8)
    }

    fn u16(&mut self, v: u16) -> Result<()> {
        self.inner.write_all(&v.to_be_bytes())?;
        Ok(())
    }

    fn i16(&mut self, v: i16) -> Result<()> {
        self.u16(v as u16)
    }

    fn i32(&mut self, v: i32) -> Result<()> {
        self.inner.write_all(&v.to_be_bytes())?;
        Ok(())
    }

    fn i64(&mut self, v: i64) -> Result<()> {
        self.inner.write_all(&v.to_be_bytes())?;
        Ok(())
    }

    fn string(&mut self, s: &str) -> Result<()> {
        let bytes = modified_utf8::encode(s);
        if bytes.len() > u16::MAX as usize {
            return Err(crate::Error::StringTooLong(bytes.len()));
        }
        self.u16(bytes.len() as u16)?;
        self.inner.write_all(&bytes)?;
        Ok(())
    }

    /// Writes a named root tag: type byte, name, payload.
    pub(crate) fn write_named_value(&mut self, name: &str, value: &Value) -> Result<()> {
        self.u8(value.tag_id().to_u8())?;
        self.string(name)?;
        self.payload(value)
    }

    /// Writes an unnamed root tag (network NBT form).
    pub(crate) fn write_unnamed_value(&mut self, value: &Value) -> Result<()> {
        self.u8(value.tag_id().to_u8())?;
        self.payload(value)
    }

    fn payload(&mut self, value: &Value) -> Result<()> {
        match value {
            Value::Byte(v) => self.i8(*v),
            Value::Short(v) => self.i16(*v),
            Value::Int(v) => self.i32(*v),
            Value::Long(v) => self.i64(*v),
            Value::Float(v) => self
                .inner
                .write_all(&v.to_bits().to_be_bytes())
                .map_err(Into::into),
            Value::Double(v) => self
                .inner
                .write_all(&v.to_bits().to_be_bytes())
                .map_err(Into::into),
            Value::ByteArray(bytes) => {
                self.i32(bytes.len() as i32)?;
                // `i8` reinterprets as the same bytes.
                let raw: Vec<u8> = bytes.iter().map(|&b| b as u8).collect();
                self.inner.write_all(&raw).map_err(Into::into)
            }
            Value::String(s) => self.string(s),
            Value::List { tag, values } => {
                // The element type comes from the actual elements when
                // present; the declared tag otherwise (may be TAG_End).
                let elem_tag = values.first().map(Value::tag_id).unwrap_or(*tag);
                self.u8(elem_tag.to_u8())?;
                self.i32(values.len() as i32)?;
                for v in values {
                    debug_assert_eq!(v.tag_id(), elem_tag, "list must be homogeneous");
                    self.payload(v)?;
                }
                Ok(())
            }
            Value::Compound(entries) => {
                for (name, v) in entries.iter() {
                    self.u8(v.tag_id().to_u8())?;
                    self.string(name)?;
                    self.payload(v)?;
                }
                self.u8(0)
            }
            Value::IntArray(values) => {
                self.i32(values.len() as i32)?;
                for v in values {
                    self.inner.write_all(&v.to_be_bytes())?;
                }
                Ok(())
            }
            Value::LongArray(values) => {
                self.i32(values.len() as i32)?;
                for v in values {
                    self.inner.write_all(&v.to_be_bytes())?;
                }
                Ok(())
            }
        }
    }
}
