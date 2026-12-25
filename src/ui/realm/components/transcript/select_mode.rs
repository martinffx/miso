//! Select mode in the Transcript: from the Composer's request, through the keys that move the
//! cursor and mark, to the copy or Esc. Its selection is the mouse's kind, and once Enter copies
//! it, it is one: it stays until the copy ends.
//!
//! The keys are derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/select_mode.rs` at
//! commit af74524125 (Apache-2.0, see `LICENSE-CODEX`), without its Vim keys and counts.

use super::Transcript;
use super::mouse_selection::{ActiveSelection, Gesture};
use crate::ui::store::ui::UiAction;
use crate::ui::views::transcript::select_mode::{Motion, SelectMode};
use crate::ui::views::transcript::snapshot::TranscriptSnapshot;
use tuirealm::event::{Key, KeyEvent};

impl Transcript {
    /// Puts a cursor over what the view shows, in place of any selection, and holds the view. With
    /// nowhere to put one, select mode is left again.
    pub(super) fn start_select_mode(&mut self) {
        let position = self.position();
        self.selecting = self.drawn_view().cloned().and_then(|drawn| {
            let cache = match drawn.viewed {
                None => &mut self.root.cache,
                Some(_) => &mut self.child.cache,
            };
            let snapshot = TranscriptSnapshot::take(drawn.props.clone());
            let (select, selection) = SelectMode::start(cache, snapshot, position, drawn.height)?;
            Some(ActiveSelection {
                selection,
                pinned: drawn.props,
                viewed: drawn.viewed,
                gesture: Gesture::Cursor(select),
            })
        });
        match self.selecting {
            Some(_) => self.hold_view(),
            None => self.clear_selection(),
        }
    }

    /// A key while select mode has the keys: only these, unmodified, do anything.
    pub(super) fn select_key(&mut self, key: &KeyEvent) {
        if !key.modifiers.is_empty() {
            return;
        }
        match key.code {
            Key::Left => self.move_cursor(Motion::Left),
            Key::Right => self.move_cursor(Motion::Right),
            Key::Up => self.move_cursor(Motion::Up),
            Key::Down => self.move_cursor(Motion::Down),
            Key::Home => self.move_cursor(Motion::LineStart),
            Key::End => self.move_cursor(Motion::LineEnd),
            Key::PageUp => self.move_cursor(Motion::PageUp),
            Key::PageDown => self.move_cursor(Motion::PageDown),
            Key::Char(' ') => self.toggle_mark(),
            Key::Enter => self.copy_and_leave(),
            Key::Esc => self.clear_selection(),
            _ => {}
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
        }) = &mut self.selecting
        else {
            return;
        };
        let cache = match viewed {
            None => &mut self.root.cache,
            Some(_) => &mut self.child.cache,
        };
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
        }) = &mut self.selecting
        else {
            return;
        };
        let cache = match viewed {
            None => &mut self.root.cache,
            Some(_) => &mut self.child.cache,
        };
        select.toggle_mark(selection, cache);
    }

    /// Leaves select mode, giving the Composer the keys, and copies what was marked.
    fn copy_and_leave(&mut self) {
        let marked = matches!(
            &self.selecting,
            Some(ActiveSelection {
                gesture: Gesture::Cursor(select),
                ..
            }) if select.has_mark()
        );
        if !marked {
            self.clear_selection();
            return;
        }
        self.ui.borrow_mut().dispatch(UiAction::SelectionStarted);
        self.copy_selection();
    }
}
