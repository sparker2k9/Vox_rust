//! Stub readers. (Populated in an upcoming commit.)
use crate::{Error, Result, Value};
use std::io::Read;

pub struct Reader<'a, R: Read> {
    _inner: &'a mut R,
}

impl<'a, R: Read> Reader<'a, R> {
    pub fn new(inner: &'a mut R) -> Self {
        Reader { _inner: inner }
    }

    pub fn read_named_value(&mut self, _depth: u32) -> Result<(String, Value)> {
        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "not implemented yet",
        )))
    }
}
