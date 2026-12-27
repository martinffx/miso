//! The UI Store's transcript slice: where the Transcript is read from, what it is doing besides,
//! and how the last copy out of it ended. The first two are here, not in the Transcript, because
//! a new Session and a change of Viewed Agent reset them, and the Screen and the Composer read
//! them. What is selected, select mode's cursor and find's query stay in the Transcript.

use super::{DisplayMode, UiState};
use crate::ui::components::footer::CopyOutcome;
use crate::ui::components::transcript::position::Position;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long the Mode Line says how a copy ended: long enough to read why one failed.
pub(crate) const COPY_NOTICE_WINDOW: Duration = Duration::from_secs(3);

/// Names one copy, so that its result is not taken for another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CopyId(pub(crate) u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopyResult {
    pub id: CopyId,
    pub outcome: CopyOutcome,
}

/// The last copy to end, and when it did.
#[derive(Debug, Clone)]
pub(crate) struct CopyNotice {
    pub result: CopyResult,
    pub at: Instant,
}

/// What the Transcript is doing besides being read, one thing at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranscriptMode {
    /// Text is selected; the Composer keeps the keys.
    Selection,
    /// The Transcript has the keys: a cursor moves and marks.
    Select,
    /// The Transcript has the keys: a query is typed and its matches walked.
    Find,
}

/// The default follows the latest output. The root's place is kept apart from the Viewed
/// Subagent's, so a visit to a child leaves it where it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TranscriptState {
    root: Position,
    child: Position,
    mode: Option<TranscriptMode>,
}

impl TranscriptState {
    /// Reads the view of `viewed`, `None` for main, from `position`.
    pub(super) fn read_from(self, viewed: Option<Uuid>, position: Position) -> Self {
        match viewed {
            None => Self {
                root: position,
                ..self
            },
            Some(_) => Self {
                child: position,
                ..self
            },
        }
    }

    /// Another Subagent is viewed, or none: its view starts at the latest output, with nothing
    /// selected, and select mode and find left.
    pub(super) fn leave_child(self) -> Self {
        Self {
            child: Position::Latest,
            mode: None,
            ..self
        }
    }

    pub(super) fn in_mode(self, mode: Option<TranscriptMode>) -> Self {
        Self { mode, ..self }
    }
}

/// Selector: where the Viewed Agent's Transcript is read from.
pub(crate) fn transcript_position(state: &UiState) -> Position {
    match state.inspected {
        None => state.transcript.root,
        Some(_) => state.transcript.child,
    }
}

/// Selector: whether the view is held where Esc and the follow control bring it back, which is
/// in Fullscreen Mode alone.
pub(crate) fn transcript_held(state: &UiState) -> bool {
    state.display_mode == DisplayMode::Fullscreen && transcript_position(state) != Position::Latest
}

/// Selector: what the Transcript is doing besides being read.
pub(crate) fn transcript_mode(state: &UiState) -> Option<TranscriptMode> {
    state.transcript.mode
}

/// Selector: whether the Transcript has a selection that the Composer's next key ends.
pub(crate) fn transcript_selected(state: &UiState) -> bool {
    state.transcript.mode == Some(TranscriptMode::Selection)
}

/// Selector: the last copy to end, however long ago.
pub(crate) fn last_copy(state: &UiState) -> Option<&CopyResult> {
    state.copy.as_ref().map(|notice| &notice.result)
}

/// Selector: the copy that ended less than `COPY_NOTICE_WINDOW` before `now`.
pub(crate) fn copy_notice(state: &UiState, now: Instant) -> Option<&CopyResult> {
    state
        .copy
        .as_ref()
        .filter(|notice| now.saturating_duration_since(notice.at) < COPY_NOTICE_WINDOW)
        .map(|notice| &notice.result)
}
