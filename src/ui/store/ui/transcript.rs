//! The UI Store's transcript slice: where the Transcript is read from. It is here, not in the
//! Transcript, because a new Session and a change of Viewed Agent reset it.

use super::UiState;
use crate::ui::views::transcript::position::Position;

/// The default follows the latest output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TranscriptState {
    pub position: Position,
}

/// Selector: where the Transcript is read from.
pub(crate) fn transcript_position(state: &UiState) -> Position {
    state.transcript.position
}
