//! Async wrappers around [`FrameCodec`] for tokio streams.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::codec::FrameCodec;
use crate::framing::PacketFrame;

const READ_CHUNK: usize = 8 * 1024;

/// Reads framed packets from an async stream, tolerating partial TCP
/// segments and compression mode switches mid-stream.
pub struct AsyncFrameReader<R> {
    inner: R,
    codec: FrameCodec,
}

impl<R: AsyncRead + Unpin> AsyncFrameReader<R> {
    /// Wraps a stream (starting uncompressed).
    pub fn new(inner: R) -> Self {
        AsyncFrameReader {
            inner,
            codec: FrameCodec::new(),
        }
    }

    /// The codec, for inspecting or changing the compression mode.
    pub fn codec(&mut self) -> &mut FrameCodec {
        &mut self.codec
    }

    /// Reads the next frame. Returns `UnexpectedEof` on a clean close
    /// between frames and `InvalidData` on a truncated frame.
    pub async fn read_frame(&mut self) -> io::Result<PacketFrame> {
        loop {
            match self.codec.next_frame() {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                // Framing errors (oversized, bad varint, bad zlib) must
                // not be retried: surface them to the caller.
                Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
            }

            let mut chunk = [0u8; READ_CHUNK];
            let n = self.inner.read(&mut chunk).await?;
            if n == 0 {
                if self.codec.buffered_len() == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "connection closed",
                    ));
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed mid-frame",
                ));
            }
            self.codec.push_bytes(&chunk[..n]);
        }
    }
}

/// Encodes a frame under `codec`'s current compression mode and writes it.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    codec: &FrameCodec,
    frame: &PacketFrame,
) -> io::Result<()> {
    let bytes = codec
        .encode(frame)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    writer.write_all(&bytes).await
}

/// Builds and writes a frame in one step.
pub async fn send_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    codec: &FrameCodec,
    id: i32,
    body: &[u8],
) -> io::Result<()> {
    write_frame(writer, codec, &PacketFrame::new(id, body)).await
}
