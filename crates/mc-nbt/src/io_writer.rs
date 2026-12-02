//! Stub writer. (Populated in an upcoming commit.)
use crate::{Result, Value};
use std::io::Write;

pub struct Writer<'a, W: Write> {
    _inner: &'a mut W,
}

impl<'a, W: Write> Writer<'a, W> {
    pub fn new(inner: &'a mut W) -> Self {
        Writer { _inner: inner }
    }

    pub fn write_named_value(&mut self, _name: &str, _value: &Value) -> Result<()> {
        Err(crate::Error::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "not implemented yet",
        )))
    }
}
