//! Newline-delimited framing: one JSON-RPC message per line.

use super::error::Fault;
use futures::{SinkExt, StreamExt};
use serde::Serialize;
use std::io;
use std::marker::PhantomData;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec, LinesCodecError};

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
        Self {
            lines: FramedRead::new(io, LinesCodec::new_with_max_length(MAX_LINE_BYTES)),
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

/// Writes messages, one line each.
pub struct Writer<W> {
    lines: FramedWrite<W, LinesCodec>,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    pub fn new(io: W) -> Self {
        Self {
            lines: FramedWrite::new(io, LinesCodec::new()),
        }
    }

    pub async fn send<M: Serialize>(&mut self, message: &M) -> io::Result<()> {
        let line = serde_json::to_string(message).map_err(io::Error::other)?;
        self.lines.send(line).await.map_err(|error| match error {
            LinesCodecError::Io(error) => error,
            other => io::Error::other(other),
        })
    }
}
