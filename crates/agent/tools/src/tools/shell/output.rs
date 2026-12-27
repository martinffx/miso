//! Live shell output: the shared chunk state, its sink and monitor.

use crate::tools::shell_input::ShellOutputChunk;
use miso_core::config::ToolLimits;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Default)]
struct ShellOutputState {
    chunks: Vec<ShellOutputChunk>,
    /// Every line break the command wrote, counted before the cap drops any, so the count
    /// is right however the reads split a line.
    newlines: u64,
    version: u64,
    emitted_version: u64,
}

#[derive(Clone)]
pub(crate) struct ShellOutputSink {
    state: Arc<Mutex<ShellOutputState>>,
    notify: Arc<Notify>,
    limits: ToolLimits,
}

pub(crate) struct ShellOutputMonitor {
    state: Arc<Mutex<ShellOutputState>>,
}

pub(super) fn shell_output_state_with_limits(
    notify: Arc<Notify>,
    limits: &ToolLimits,
) -> (ShellOutputSink, ShellOutputMonitor) {
    let state = Arc::new(Mutex::new(ShellOutputState::default()));
    (
        ShellOutputSink {
            state: Arc::clone(&state),
            notify,
            limits: limits.clone(),
        },
        ShellOutputMonitor { state },
    )
}

impl ShellOutputSink {
    pub(super) fn append(&self, chunk: ShellOutputChunk) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.newlines += chunk_text(&chunk).matches('\n').count() as u64;
        append_live_output_with_limits(&mut state.chunks, chunk, &self.limits);
        state.version = state.version.wrapping_add(1);
        drop(state);
        self.notify.notify_one();
    }
}

/// What the monitor hands out when output changed: the capped chunks, and how many lines the
/// command has written in all, which the cap cannot lose.
pub(crate) struct ShellOutputUpdate {
    pub(crate) chunks: Vec<ShellOutputChunk>,
    pub(crate) lines: u64,
}

impl ShellOutputMonitor {
    pub(crate) fn take_update(&self) -> Option<ShellOutputUpdate> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.version == state.emitted_version {
            return None;
        }
        state.emitted_version = state.version;
        // A last line still being written counts as a line.
        let unfinished = state
            .chunks
            .last()
            .is_some_and(|chunk| !chunk_text(chunk).ends_with('\n'));
        Some(ShellOutputUpdate {
            chunks: state.chunks.clone(),
            lines: state.newlines + u64::from(unfinished),
        })
    }
}

#[cfg(test)]
pub(super) fn append_live_output(chunks: &mut Vec<ShellOutputChunk>, chunk: ShellOutputChunk) {
    append_live_output_with_limits(chunks, chunk, &ToolLimits::default());
}

fn append_live_output_with_limits(
    chunks: &mut Vec<ShellOutputChunk>,
    chunk: ShellOutputChunk,
    limits: &ToolLimits,
) {
    match (chunks.last_mut(), chunk) {
        (Some(ShellOutputChunk::Stdout(previous)), ShellOutputChunk::Stdout(next))
        | (Some(ShellOutputChunk::Stderr(previous)), ShellOutputChunk::Stderr(next)) => {
            previous.push_str(&next);
        }
        (_, ShellOutputChunk::Stdout(text)) if !text.is_empty() => {
            chunks.push(ShellOutputChunk::Stdout(text));
        }
        (_, ShellOutputChunk::Stderr(text)) if !text.is_empty() => {
            chunks.push(ShellOutputChunk::Stderr(text));
        }
        _ => return,
    }
    trim_live_output(chunks, limits);
}

fn trim_live_output(chunks: &mut Vec<ShellOutputChunk>, limits: &ToolLimits) {
    let max_lines = limits.shell_live_output_lines.get();
    let mut lines = chunks.iter().map(chunk_line_count).sum::<usize>();
    while lines > max_lines {
        let excess = lines - max_lines;
        let removed = trim_oldest_lines(chunks, excess);
        if removed == 0 {
            break;
        }
        lines = lines.saturating_sub(removed);
    }

    let max_bytes = limits.shell_live_output_bytes.get();
    let mut bytes = chunks.iter().map(chunk_text).map(str::len).sum::<usize>();
    while bytes > max_bytes {
        let removed = trim_oldest_bytes(chunks, bytes - max_bytes);
        if removed == 0 {
            break;
        }
        bytes = bytes.saturating_sub(removed);
    }
}

fn trim_oldest_lines(chunks: &mut Vec<ShellOutputChunk>, lines: usize) -> usize {
    let Some(chunk) = chunks.first_mut() else {
        return 0;
    };
    let text = chunk_text_mut(chunk);
    let available = text.lines().count().max(1);
    if lines >= available {
        chunks.remove(0);
        return available;
    }

    let mut removed = 0;
    let mut boundary = 0;
    for (index, character) in text.char_indices() {
        if character == '\n' {
            removed += 1;
            boundary = index + character.len_utf8();
            if removed == lines {
                break;
            }
        }
    }
    text.drain(..boundary);
    removed
}

fn trim_oldest_bytes(chunks: &mut Vec<ShellOutputChunk>, bytes: usize) -> usize {
    let Some(chunk) = chunks.first_mut() else {
        return 0;
    };
    let text = chunk_text_mut(chunk);
    if bytes >= text.len() {
        let removed = text.len();
        chunks.remove(0);
        return removed;
    }

    let mut boundary = bytes;
    while !text.is_char_boundary(boundary) {
        boundary += 1;
    }
    text.drain(..boundary);
    // Rounding up to a whole character can take the last one.
    if text.is_empty() {
        chunks.remove(0);
    }
    boundary
}

pub(super) fn chunk_line_count(chunk: &ShellOutputChunk) -> usize {
    chunk_text(chunk).lines().count().max(1)
}

pub(super) fn chunk_text(chunk: &ShellOutputChunk) -> &str {
    match chunk {
        ShellOutputChunk::Stdout(text) | ShellOutputChunk::Stderr(text) => text,
    }
}

fn chunk_text_mut(chunk: &mut ShellOutputChunk) -> &mut String {
    match chunk {
        ShellOutputChunk::Stdout(text) | ShellOutputChunk::Stderr(text) => text,
    }
}
