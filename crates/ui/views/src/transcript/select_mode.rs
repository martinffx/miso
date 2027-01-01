//! Select mode in the Transcript: from the Composer's request, through the keys that move the
//! cursor and mark, to the copy or Esc. Its selection is the mouse's kind, and once Enter copies
//! it, it is one: it stays until the copy ends.
//!
//! The keys are derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/select_mode.rs` at
//! commit af74524125 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: its Vim keys and counts
//! are left out.

use super::mouse_selection::{ActiveSelection, Gesture};
use super::{Doing, Transcript};
use miso_ui_components::transcript::select_mode::{Motion, SelectMode};
use miso_ui_store::ui::{TranscriptMode, UiAction};
use tuirealm::event::{Key, KeyEvent};

/// What a key does in select mode.
pub(crate) enum SelectKey {
    Move(Motion),
    Mark,
    Copy,
    Leave,
}

impl SelectKey {
    /// `None` for a key that is not select mode's: only these, unmodified, are.
    pub(crate) fn parse(key: &KeyEvent) -> Option<Self> {
        if !key.modifiers.is_empty() {
            return None;
        }
        Some(match key.code {
            Key::Left => Self::Move(Motion::Left),
            Key::Right => Self::Move(Motion::Right),
            Key::Up => Self::Move(Motion::Up),
            Key::Down => Self::Move(Motion::Down),
            Key::Home => Self::Move(Motion::LineStart),
            Key::End => Self::Move(Motion::LineEnd),
            Key::PageUp => Self::Move(Motion::PageUp),
            Key::PageDown => Self::Move(Motion::PageDown),
            Key::Char(' ') => Self::Mark,
            Key::Enter => Self::Copy,
            Key::Esc => Self::Leave,
            _ => return None,
        })
    }
}

impl Transcript {
    /// Puts a cursor over what the view shows, in place of any selection, and holds the view. With
    /// nowhere to put one, select mode is left again.
    pub(super) fn start_select_mode(&mut self) {
        let position = self.position();
        let started = self.drawn_view().cloned().and_then(|drawn| {
            let cache = &mut self.panes.of(drawn.viewed).cache;
            let (select, selection) =
                SelectMode::start(cache, drawn.props, position, drawn.height)?;
            Some(ActiveSelection {
                selection: Box::new(selection),
                viewed: drawn.viewed,
                gesture: Gesture::Cursor(select),
                gathering: None,
            })
        });
        match started {
            Some(selecting) => {
                self.doing = Doing::Selecting(selecting);
                self.scroll(0);
            }
            None => self.leave_transcript_mode(),
        }
    }

    /// A key while select mode has the keys: any that is not its own does nothing.
    pub(super) fn select_key(&mut self, key: &KeyEvent) {
        match SelectKey::parse(key) {
            Some(SelectKey::Move(motion)) => self.move_cursor(motion),
            Some(SelectKey::Mark) => self.toggle_mark(),
            Some(SelectKey::Copy) => self.copy_and_leave(),
            Some(SelectKey::Leave) => self.leave_transcript_mode(),
            None => {}
        }
    }

    fn move_cursor(&mut self, motion: Motion) {
        let position = self.position();
        let Some(height) = self.drawn_view().map(|drawn| drawn.height) else {
            return;
        };
        let Some(ActiveSelection {
            selection,
            viewed,
            gesture: Gesture::Cursor(select),
            ..
        }) = self.doing.selection_mut()
        else {
            return;
        };
        let cache = &mut self.panes.of(*viewed).cache;
        let to = select.motion(selection, cache, position, height, motion);
        if to != position {
            self.read_from(to);
        }
    }

    fn toggle_mark(&mut self) {
        let Some(ActiveSelection {
            selection,
            viewed,
            gesture: Gesture::Cursor(select),
            ..
        }) = self.doing.selection_mut()
        else {
            return;
        };
        let cache = &mut self.panes.of(*viewed).cache;
        select.toggle_mark(selection, cache);
    }

    /// Leaves select mode, giving the Composer the keys, and copies what was marked.
    fn copy_and_leave(&mut self) {
        let marked = matches!(
            self.doing.selection(),
            Some(ActiveSelection {
                gesture: Gesture::Cursor(select),
                ..
            }) if select.has_mark()
        );
        if !marked {
            self.leave_transcript_mode();
            return;
        }
        self.ui
            .borrow_mut()
            .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Selection)));
        self.copy_selection();
    }
}
