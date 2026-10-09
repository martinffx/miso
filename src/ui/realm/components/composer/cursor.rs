//! Cursor-position math and cursor-hint bookkeeping for the composer.
//!
//! This module holds the pure text-buffer editing mechanics that
//! `Composer` layers on top of the underlying `TextArea` widget: computing
//! where the cursor lands after a vertical move, a word-boundary jump, or an
//! arbitrary text change, plus the `cursor_column_hint`/`cursor_index_hint`
//! bookkeeping the composer needs because the widget itself doesn't expose a
//! stable cursor offset. Picker state and key dispatch stay in the parent
//! `composer` module.

use super::{Composer, ComposerAction, input_fits, key_to_action};
use crate::ui::realm::types::UiMsg;
use tuirealm::command::{Cmd, Direction, Position};
use tuirealm::component::Component;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

pub(super) fn changed_text_cursor(previous: &str, current: &str) -> Option<usize> {
    let prefix = previous
        .chars()
        .zip(current.chars())
        .take_while(|(left, right)| left == right)
        .count();
    (previous != current).then_some(prefix)
}

pub(super) fn move_cursor_vertically(text: &str, cursor: usize, direction: isize) -> Option<usize> {
    let lines = text.split('\n').collect::<Vec<_>>();
    let mut remaining = cursor;
    let (row, column) = lines.iter().enumerate().find_map(|(row, line)| {
        let line_len = line.chars().count();
        if remaining <= line_len {
            Some((row, remaining))
        } else {
            remaining = remaining.saturating_sub(line_len + 1);
            None
        }
    })?;
    let target_row = row.checked_add_signed(direction)?;
    let target = lines.get(target_row)?;
    let target_column = column.min(target.chars().count());
    Some(
        lines[..target_row]
            .iter()
            .map(|line| line.chars().count() + 1)
            .sum::<usize>()
            + target_column,
    )
}

pub(super) fn move_cursor_by_word(text: &str, cursor: usize, forward: bool) -> usize {
    let chars = text.chars().collect::<Vec<_>>();
    if forward {
        let Some(first) = chars.get(cursor) else {
            return chars.len();
        };
        let mut previous_kind = word_kind(*first);
        chars
            .iter()
            .enumerate()
            .skip(cursor + 1)
            .find_map(|(index, ch)| {
                let current_kind = word_kind(*ch);
                let found = (current_kind != WordKind::Space && current_kind != previous_kind)
                    .then_some(index);
                previous_kind = current_kind;
                found
            })
            .unwrap_or(chars.len())
    } else {
        let mut index = cursor.min(chars.len());
        while index > 0 && word_kind(chars[index - 1]) == WordKind::Space {
            index -= 1;
        }
        let Some(first) = index.checked_sub(1).and_then(|index| chars.get(index)) else {
            return 0;
        };
        let kind = word_kind(*first);
        while index > 0 && word_kind(chars[index - 1]) == kind {
            index -= 1;
        }
        index
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Space,
    Punct,
    Other,
}

fn word_kind(ch: char) -> WordKind {
    if ch.is_whitespace() {
        WordKind::Space
    } else if ch != '_' && ch.is_ascii_punctuation() {
        WordKind::Punct
    } else {
        WordKind::Other
    }
}

impl Composer {
    /// Replaces the text and places the cursor at char offset `cursor`, for edits
    /// the model makes on the user's behalf (slash-command preview and restore, and
    /// history recall).
    pub(super) fn set_text_with_cursor(&mut self, text: &str, cursor: usize) {
        let end = text.chars().count();
        let cursor = cursor.min(end);
        let multiline = text.contains('\n');
        self.clear();
        self.component.paste(text);
        if !multiline {
            // Each step recounts the line, so walk from the nearer edge.
            if cursor <= end / 2 {
                self.component.perform(Cmd::GoTo(Position::Begin));
                for _ in 0..cursor {
                    self.component.perform(Cmd::Move(Direction::Right));
                }
            } else {
                self.component.perform(Cmd::GoTo(Position::End));
                for _ in cursor..end {
                    self.component.perform(Cmd::Move(Direction::Left));
                }
            }
        }
        self.cursor_index_hint = Some(if multiline { end } else { cursor });
        self.cursor_column_hint = (!multiline).then_some(cursor);
        self.line_count = Self::line_count_from_state(self.state()).unwrap_or(1);
        self.limit_error = !input_fits(text);
    }

    /// Whether an Up (`direction` -1) or Down (+1) would leave the draft. A
    /// single-line draft is on both edges; a multi-line draft needs a known
    /// cursor, since the widget does not expose one.
    fn is_at_vertical_edge(&self, direction: isize) -> bool {
        let text = self.current_text();
        if !text.contains('\n') {
            return true;
        }
        self.cursor_index_hint
            .is_some_and(|cursor| move_cursor_vertically(&text, cursor, direction).is_none())
    }

    /// The history intent for an Up or Down that would leave the draft.
    /// Only plain Down carries the Agents shortcut; Ctrl+N does not.
    pub(super) fn history_intent(&self, key: &KeyEvent) -> Option<UiMsg> {
        let bare_arrow = matches!(key.code, Key::Up | Key::Down) && key.modifiers.is_empty();
        let ctrl_letter =
            matches!(key.code, Key::Char(_)) && key.modifiers == KeyModifiers::CONTROL;
        if !bare_arrow && !ctrl_letter {
            return None;
        }
        match key_to_action(key)? {
            ComposerAction::Move(Direction::Up) => {
                self.is_at_vertical_edge(-1).then_some(UiMsg::HistoryOlder)
            }
            ComposerAction::Move(Direction::Down) => {
                self.is_at_vertical_edge(1).then_some(UiMsg::HistoryNewer {
                    agents_shortcut: key.code == Key::Down && key.modifiers.is_empty(),
                })
            }
            _ => None,
        }
    }

    pub(super) fn is_at_start_position(&self) -> bool {
        matches!(self.cursor_column_hint, Some(0)) && !self.current_text().contains('\n')
    }

    pub(super) fn is_at_file_reference_trigger_position(&self) -> bool {
        let text = self.current_text();
        if text.is_empty() {
            return true;
        }

        let chars = text.chars().collect::<Vec<_>>();
        let Some(cursor_hint) = self.cursor_index_hint.or(self.cursor_column_hint) else {
            return chars.last().is_some_and(|ch| *ch == '\n');
        };
        let cursor = cursor_hint.min(chars.len());
        cursor == 0
            || chars
                .get(cursor.saturating_sub(1))
                .is_some_and(|ch| ch.is_whitespace())
    }

    pub(super) fn char_before_cursor(&self) -> Option<char> {
        let text = self.current_text();
        let chars = text.chars().collect::<Vec<_>>();
        let cursor_hint = self.cursor_index_hint.or(self.cursor_column_hint)?;
        let cursor = cursor_hint.min(chars.len());
        cursor
            .checked_sub(1)
            .and_then(|index| chars.get(index))
            .copied()
    }

    pub(super) fn update_cursor_hint_after_paste(
        &mut self,
        previous_text: &str,
        inserted_text: &str,
    ) {
        let current_text = self.current_text();
        self.cursor_index_hint = self.cursor_index_hint.map(|cursor| {
            cursor
                .saturating_add(inserted_text.chars().count())
                .min(current_text.chars().count())
        });

        if previous_text.contains('\n')
            || current_text.contains('\n')
            || inserted_text.contains('\n')
        {
            self.cursor_column_hint = None;
            return;
        }

        self.cursor_column_hint = self.cursor_column_hint.map(|cursor| {
            cursor
                .saturating_add(inserted_text.chars().count())
                .min(current_text.chars().count())
        });
    }

    pub(super) fn update_cursor_hint(&mut self, action: &ComposerAction, previous_text: &str) {
        let current_text = self.current_text();
        let current_len = current_text.chars().count();
        let previous_cursor = self.cursor_index_hint;
        self.cursor_index_hint = match action {
            ComposerAction::GoTo(Position::Begin) => previous_cursor.map(|cursor| {
                previous_text
                    .chars()
                    .take(cursor)
                    .enumerate()
                    .filter_map(|(i, ch)| (ch == '\n').then_some(i + 1))
                    .last()
                    .unwrap_or(0)
            }),
            ComposerAction::GoTo(Position::End) => previous_cursor.map(|cursor| {
                cursor
                    + previous_text
                        .chars()
                        .skip(cursor)
                        .take_while(|ch| *ch != '\n')
                        .count()
            }),
            ComposerAction::GoTo(Position::At(_)) => None,
            ComposerAction::Type(_) | ComposerAction::Newline => {
                self.cursor_index_hint.map(|cursor| {
                    cursor
                        .saturating_add(current_len.saturating_sub(previous_text.chars().count()))
                        .min(current_len)
                })
            }
            ComposerAction::Move(Direction::Left) => self
                .cursor_index_hint
                .map(|cursor| cursor.saturating_sub(1)),
            ComposerAction::Move(Direction::Right) => self
                .cursor_index_hint
                .map(|cursor| cursor.saturating_add(1).min(current_len)),
            ComposerAction::Delete => self
                .cursor_index_hint
                .map(|cursor| cursor.saturating_sub(1).min(current_len)),
            ComposerAction::Cancel | ComposerAction::DelLineByEnd => {
                self.cursor_index_hint.map(|cursor| cursor.min(current_len))
            }
            ComposerAction::DelLineByHead => previous_cursor.map(|cursor| {
                cursor.saturating_sub(previous_text.chars().count().saturating_sub(current_len))
            }),
            ComposerAction::Move(Direction::Up) => previous_cursor.and_then(|cursor| {
                move_cursor_vertically(previous_text, cursor, -1).or(Some(cursor))
            }),
            ComposerAction::Move(Direction::Down) => previous_cursor.and_then(|cursor| {
                move_cursor_vertically(previous_text, cursor, 1).or(Some(cursor))
            }),
            ComposerAction::DelWord => {
                changed_text_cursor(previous_text, &current_text).or(previous_cursor)
            }
            ComposerAction::DelNextWord => previous_cursor.map(|cursor| cursor.min(current_len)),
            ComposerAction::MoveWordBack => {
                previous_cursor.map(|cursor| move_cursor_by_word(previous_text, cursor, false))
            }
            ComposerAction::MoveWordForward => {
                previous_cursor.map(|cursor| move_cursor_by_word(previous_text, cursor, true))
            }
            ComposerAction::Submit | ComposerAction::Interrupt(_) | ComposerAction::CycleMode => {
                self.cursor_index_hint
            }
        };

        if previous_text.contains('\n') || current_text.contains('\n') {
            self.cursor_column_hint = None;
            return;
        }

        self.cursor_column_hint = match action {
            ComposerAction::GoTo(Position::Begin) => Some(0),
            ComposerAction::GoTo(Position::End) => Some(current_len),
            ComposerAction::GoTo(Position::At(_)) => None,
            ComposerAction::Type(_) => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_add(1).min(current_len)),
            ComposerAction::Move(Direction::Left) => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_sub(1)),
            ComposerAction::Move(Direction::Right) => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_add(1).min(current_len)),
            ComposerAction::Delete => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_sub(1).min(current_len)),
            ComposerAction::Cancel | ComposerAction::DelLineByEnd => self
                .cursor_column_hint
                .map(|cursor| cursor.min(current_len)),
            ComposerAction::DelLineByHead => Some(0),
            ComposerAction::Newline => None,
            ComposerAction::Move(Direction::Up)
            | ComposerAction::Move(Direction::Down)
            | ComposerAction::DelWord
            | ComposerAction::DelNextWord
            | ComposerAction::MoveWordBack
            | ComposerAction::MoveWordForward => self.cursor_index_hint,
            ComposerAction::Submit | ComposerAction::Interrupt(_) | ComposerAction::CycleMode => {
                self.cursor_column_hint
            }
        };
    }
}
