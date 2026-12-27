//! Server-sent-events framing shared by every streaming backend: splits a byte
//! stream into frames and parses each into an [`SseMessage`].

use miso_core::provider::types::ProviderError;

pub(crate) const MAX_SSE_BUFFER_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct SseDecoder {
    buffer: Vec<u8>,
}

impl SseDecoder {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseMessage>, ProviderError> {
        if self.buffer.len().saturating_add(chunk.len()) > MAX_SSE_BUFFER_BYTES {
            return Err(ProviderError::Parse(format!(
                "SSE frame exceeded {MAX_SSE_BUFFER_BYTES} byte buffer limit"
            )));
        }

        self.buffer.extend_from_slice(chunk);
        let mut messages = Vec::new();

        while let Some((idx, delimiter_len)) = find_frame_boundary(&self.buffer) {
            let frame = self.buffer.drain(..idx).collect::<Vec<u8>>();
            self.buffer.drain(..delimiter_len);
            let frame = std::str::from_utf8(&frame)
                .map_err(|err| ProviderError::Parse(format!("invalid SSE frame: {err}")))?;
            if let Some(message) = parse_sse_message(frame) {
                messages.push(message);
            }
        }

        Ok(messages)
    }

    pub(crate) fn has_buffered_data(&self) -> bool {
        !self.buffer.is_empty()
    }
}

fn find_frame_boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut idx = 0;
    while idx < buffer.len() {
        match buffer[idx] {
            b'\n' if buffer.get(idx + 1) == Some(&b'\n') => return Some((idx, 2)),
            b'\r' if buffer.get(idx + 1) == Some(&b'\r') => return Some((idx, 2)),
            b'\r'
                if buffer.get(idx + 1) == Some(&b'\n')
                    && buffer.get(idx + 2) == Some(&b'\r')
                    && buffer.get(idx + 3) == Some(&b'\n') =>
            {
                return Some((idx, 4));
            }
            _ => idx += 1,
        }
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseMessage {
    pub(crate) event: Option<String>,
    pub(crate) data: String,
}

pub(crate) fn parse_sse_message(frame: &str) -> Option<SseMessage> {
    let mut event = None;
    let mut data_lines = Vec::new();

    for line in frame.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event = Some(value.trim_start().to_string());
            continue;
        }
        if let Some(value) = line.strip_prefix("data:") {
            data_lines.push(value.trim_start().to_string());
        }
    }

    if data_lines.is_empty() {
        return None;
    }

    Some(SseMessage {
        event,
        data: data_lines.join("\n"),
    })
}
