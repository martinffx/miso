//! Find in the Transcript: from the Composer's request, through the query typed in the
//! Transcript's bottom row, to Enter, which stays at the match, or Esc, which returns to where
//! the view was. It searches the Session as it is now, a bounded amount each frame.
//!
//! The keys are derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/search.rs` and
//! `search_footer.rs` at commit af74524125 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso:
//! the query is edited in the `TextEditor` and kept to one line, and reading mode is left out.

use super::{Doing, Transcript};
use crate::agent::types::Session;
use crate::keymap::{Chord, KeyAction, Keymap, Resolution};
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::components::text_editor::{EditAction, TextEditor};
use crate::ui::store::ui::{TranscriptMode, keymap, theme};
use crate::ui::theme::UiTheme;
use crate::ui::views::transcript::position::{Position, TranscriptLayout};
use crate::ui::views::transcript::search::Search;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;
use uuid::Uuid;

/// The query's label, on a row wide enough to spare it.
const LABEL: &str = "Find: ";
const LABELLED_WIDTH: u16 = 30;

/// What a key does in find.
pub(crate) enum FindKey {
    Newer,
    Older,
    /// Closes find at the match.
    Stay,
    /// Closes find and returns to where it was opened.
    Return,
    PageUp,
    PageDown,
    Edit(EditAction),
    /// Find's own, with nothing to do: its key again, or a line break in a query of one line.
    Ignored,
}

impl FindKey {
    /// `None` for a key that is not find's. Its fixed keys come first, then whatever edits or
    /// types, so a key bound to another action is that action's only if it does neither.
    pub(crate) fn parse(keymap: &Keymap, key: &KeyEvent) -> Option<Self> {
        let plain = key.modifiers.is_empty();
        let control = key.modifiers == KeyModifiers::CONTROL;
        Some(match key.code {
            Key::Char('n') if control => Self::Newer,
            Key::Char('p') if control => Self::Older,
            Key::Enter if plain => Self::Stay,
            Key::Esc if plain => Self::Return,
            Key::PageUp if plain => Self::PageUp,
            Key::PageDown if plain => Self::PageDown,
            _ => match keymap.resolve(&[], Chord::from(key)) {
                Resolution::Bound(KeyAction::Edit(command)) => Self::Edit(command.into()),
                Resolution::Bound(KeyAction::Newline) => Self::Ignored,
                resolution => match EditAction::typed(key) {
                    Some(edit) => Self::Edit(edit),
                    None if resolution == Resolution::Bound(KeyAction::TranscriptFind) => {
                        Self::Ignored
                    }
                    None => return None,
                },
            },
        })
    }
}

/// One find, over the view it was opened on.
pub(super) struct Find {
    viewed: Option<Uuid>,
    session: Uuid,
    query: TextEditor,
    search: Search,
    /// Where the view was read from when find opened.
    origin: Position,
}

impl Find {
    fn new(
        viewed: Option<Uuid>,
        session: &Session,
        origin: Position,
        theme: UiTheme,
        clock: Clock,
    ) -> Self {
        Self {
            viewed,
            session: session.id(),
            query: TextEditor::new(theme).with_clock(clock),
            search: Search::default(),
            origin,
        }
    }

    /// Whether it is still of what is shown: the same agent's same Session, and not closed.
    pub(super) fn outlives(
        &self,
        viewed: Option<Uuid>,
        live: &Session,
        mode: Option<TranscriptMode>,
    ) -> bool {
        self.viewed == viewed && self.session == live.id() && mode == Some(TranscriptMode::Find)
    }

    /// Lights the matches in the `area` that shows `layout` from `position`, the current one
    /// apart from the rest.
    pub(super) fn light(
        &self,
        frame: &mut Frame,
        area: Rect,
        layout: &TranscriptLayout,
        position: Position,
        theme: &UiTheme,
    ) {
        let other = Style::default().add_modifier(Modifier::REVERSED);
        for (cells, current) in self
            .search
            .highlighted(layout, position, area.width, area.height)
        {
            let cells = Rect {
                x: area.x + cells.x,
                y: area.y + cells.y,
                ..cells
            };
            let style = if current {
                theme.accent_reversed
            } else {
                other
            };
            frame.buffer_mut().set_style(cells, style);
        }
    }

    /// The query with its cursor, which `focused` shows, and the count at the right.
    pub(super) fn draw(&mut self, frame: &mut Frame, row: Rect, theme: UiTheme, focused: bool) {
        let label = if row.width >= LABELLED_WIDTH {
            LABEL
        } else {
            ""
        };
        let count = self.count();
        let label_width = label.width() as u16;
        let count_width = count.width() as u16;
        let query_width = row.width.saturating_sub(label_width + count_width + 1);
        let at = |x: u16, width: u16| Rect {
            x: row.x + x,
            width,
            ..row
        };
        frame.render_widget(
            Paragraph::new(Line::styled(label, theme.secondary)),
            at(0, label_width.min(row.width)),
        );
        frame.render_widget(
            Paragraph::new(Line::styled(count, theme.secondary).right_aligned()),
            at(
                row.width - count_width.min(row.width),
                count_width.min(row.width),
            ),
        );
        if query_width > 0 {
            self.query.set_theme(theme);
            self.query.set_focused(focused);
            self.query.blink();
            self.query.draw(frame, at(label_width, query_width));
        }
    }

    /// The current match and the total, marked while there is more to search.
    fn count(&self) -> String {
        if self.query.text().is_empty() {
            return String::new();
        }
        let finished = self.search.finished();
        match (self.search.number(), self.search.total()) {
            (Some(number), total) if finished => format!("{number}/{total}"),
            (Some(number), total) => format!("{number}/{total}…"),
            (None, 0) if finished => "no matches".to_string(),
            (None, _) => "searching…".to_string(),
        }
    }
}

impl Transcript {
    /// Opens find over what the view shows, in place of any selection. With no view to search,
    /// find is left again.
    pub(super) fn start_find(&mut self) {
        let origin = self.position();
        let Some(drawn) = self.drawn_view() else {
            self.clear_selection();
            return;
        };
        let theme = self.ui.borrow().select(theme);
        let find = Find::new(
            drawn.viewed,
            &drawn.props.session,
            origin,
            theme,
            self.clock.clone(),
        );
        self.doing = Doing::Finding(Box::new(find));
    }

    /// One frame's share of the search, over the layout on screen.
    pub(super) fn tick_find(&mut self) {
        let Some((viewed, width)) = self
            .drawn_view()
            .map(|drawn| (drawn.viewed, drawn.props.width))
        else {
            return;
        };
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        let Some(layout) = self.panes.of(viewed).cache.laid_out() else {
            return;
        };
        if find.search.step(&find.query.text(), layout, width) {
            self.reveal_match();
        }
    }

    /// Moves no further than it takes to show the current match, and holds the view there.
    fn reveal_match(&mut self) {
        let Some(drawn) = self.drawn_view() else {
            return;
        };
        let (viewed, height) = (drawn.viewed, drawn.height);
        let from = self.position();
        let Doing::Finding(find) = &self.doing else {
            return;
        };
        let Some(layout) = self.panes.of(viewed).cache.laid_out() else {
            return;
        };
        if find.search.number().is_none() {
            return;
        }
        let to = match find.search.reveal(layout, from, height) {
            Position::Latest => layout.hold(from, height, 0),
            held => held,
        };
        self.move_to(to);
    }

    /// A key while find has the keys: any that is not its own does nothing.
    pub(super) fn find_key(&mut self, key: &KeyEvent) {
        let keys = self.ui.borrow().select(keymap);
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        match FindKey::parse(&keys, key) {
            Some(FindKey::Newer) => {
                find.search.next();
                self.reveal_match();
            }
            Some(FindKey::Older) => {
                find.search.previous();
                self.reveal_match();
            }
            Some(FindKey::Stay) => self.clear_selection(),
            Some(FindKey::Return) => {
                let origin = find.origin;
                self.clear_selection();
                self.read_from(origin);
            }
            Some(FindKey::PageUp) => self.page(false),
            Some(FindKey::PageDown) => self.page(true),
            Some(FindKey::Edit(edit)) => {
                find.query.edit(&edit);
                find.query.reset_cursor();
            }
            Some(FindKey::Ignored) | None => {}
        }
    }

    /// A paste into the query, its line breaks closed up: the query is one line.
    pub(super) fn find_paste(&mut self, text: &str) {
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        let line = text
            .trim_matches(['\r', '\n'])
            .replace("\r\n", " ")
            .replace(['\r', '\n'], " ");
        // A paste over the input limit inserts nothing.
        let _ = find.query.paste(&line);
        find.query.reset_cursor();
    }
}
