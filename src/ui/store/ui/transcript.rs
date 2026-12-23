//! The UI Store's transcript slice: where the Transcript is read from. It is here, not in the
//! Transcript, because a new Session and a change of Viewed Agent reset it, and the Composer's
//! Esc reads it.

use super::{DisplayMode, UiState};
use crate::ui::views::transcript::position::Position;
use uuid::Uuid;

/// The default follows the latest output. The root's place is kept apart from the Viewed
/// Subagent's, so a visit to a child leaves it where it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TranscriptState {
    root: Position,
    child: Position,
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

    /// Another Subagent is viewed, or none: its view starts at the latest output.
    pub(super) fn leave_child(self) -> Self {
        Self {
            child: Position::Latest,
            ..self
        }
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
