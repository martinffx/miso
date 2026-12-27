//! Newline-delimited framing: one JSON-RPC message per line.

use super::error::Fault;
use futures::StreamExt;
use serde::Serialize;
use std::io;
use std::marker::PhantomData;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_util::codec::{FramedRead, LinesCodec, LinesCodecError};

/// The longest line a peer may send. A snapshot of a long Session is one line.
pub const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// A message that parses from one line.
pub trait Incoming: Sized {
    fn parse(line: &str) -> Result<Self, Fault>;
}

/// Reads messages of type `In`. A line that is not a valid message is a `Fault` and the next call
/// reads the next line. A line over `MAX_LINE_BYTES` or not UTF-8 is an IO error. The codec
/// discards to the next newline, but the connection is ended anyway and the peer reconnects.
pub struct Reader<R, In> {
    lines: FramedRead<R, LinesCodec>,
    _in: PhantomData<fn() -> In>,
}

impl<R: AsyncRead + Unpin, In: Incoming> Reader<R, In> {
    pub fn new(io: R) -> Self {
        Self::with_max_line(io, MAX_LINE_BYTES)
    }

    pub(crate) fn with_max_line(io: R, max: usize) -> Self {
        Self {
            lines: FramedRead::new(io, LinesCodec::new_with_max_length(max)),
            _in: PhantomData,
        }
    }

    /// The next message or fault; `None` at the end of the stream.
    pub async fn next(&mut self) -> io::Result<Option<Result<In, Fault>>> {
        match self.lines.next().await {
            None => Ok(None),
            Some(Ok(line)) => Ok(Some(In::parse(&line))),
            Some(Err(LinesCodecError::Io(error))) => Err(error),
            Some(Err(error @ LinesCodecError::MaxLineLengthExceeded)) => {
                Err(io::Error::new(io::ErrorKind::InvalidData, error))
            }
        }
    }
}

/// Why a message was not written.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// Over the line limit: nothing was written, so the stream stays usable.
    #[error("the message is over the line limit")]
    TooLong,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Writes messages, one line each.
pub struct Writer<W> {
    io: W,
    max: usize,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    /// The Server's limit is its own, so only tests write with the default.
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(io: W) -> Self {
        Self::with_max_line(io, MAX_LINE_BYTES)
    }

    pub fn with_max_line(io: W, max: usize) -> Self {
        Self { io, max }
    }

    /// Writes `message` from the buffer it is serialised into: a Snapshot is one long line, too
    /// big to copy again.
    pub async fn send<M: Serialize>(&mut self, message: &M) -> Result<(), SendError> {
        let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
        if line.len() > self.max {
            return Err(SendError::TooLong);
        }
        line.push(b'\n');
        self.io.write_all(&line).await?;
        Ok(self.io.flush().await?)
    }
}
