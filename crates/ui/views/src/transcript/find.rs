//! Find in the Transcript: from the Composer's request, through the query typed in the
//! Transcript's bottom row, to Enter, which stays at the match, or Esc, which returns to where
//! the view was. It searches the turns the UI holds at once, a bounded amount each frame. Once
//! the query has rested, the Daemon searches the whole Session Log, and its answer decides the
//! count and the order of the matches.
//!
//! The keys are derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/search.rs` and
//! `search_footer.rs` at commit af74524125 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso:
//! the query is edited in the `TextEditor` and kept to one line, and reading mode is left out.

use super::{Doing, Transcript};
use crate::text_editor::{EditAction, TextEditor};
use crate::theme;
use miso_core::find::Query;
use miso_core::identity::Same;
use miso_core::keymap::Keymap;
use miso_core::protocol::RequestId;
use miso_core::types::{Excerpt, TurnId};
use miso_core::view_state::CursorStyle;
use miso_ui_components::projection::{Opened, Verbosity};
use miso_ui_components::theme::UiTheme;
use miso_ui_components::transcript::position::{Position, TranscriptLayout};
use miso_ui_components::transcript::results::{Hit, Results};
use miso_ui_components::transcript::search::Search;
use miso_ui_store::ui::{TranscriptMode, keymap};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;
use uuid::Uuid;

/// The query's label, on a row wide enough to spare it.
const LABEL: &str = "Find: ";
const LABELLED_WIDTH: u16 = 30;
/// How long the query rests before the Daemon is asked.
const PAUSE: Duration = Duration::from_millis(150);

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
}

impl FindKey {
    /// `None` for a key that is not find's. Its fixed keys come first, then whatever edits or
    /// types, so a key bound to another action is that action's only if it does neither. `None`
    /// also for find's own key and a line break, which do nothing.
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
            _ => match EditAction::resolve(keymap, key)? {
                EditAction::Newline => return None,
                edit => Self::Edit(edit),
            },
        })
    }
}

/// One find, over the view it was opened on.
pub(super) struct Find {
    pub(super) viewed: Option<Uuid>,
    session: Uuid,
    query: TextEditor,
    search: Search,
    daemon: Daemon,
    /// Whether the user has moved among the matches of this query.
    stepped: bool,
    /// Where the view was read from when find opened, and what was open in it.
    origin: Position,
    opened: [Arc<HashSet<Opened>>; Verbosity::ALL.len()],
    /// The turns around `origin`, held so that Esc finds them.
    pub(super) origin_turns: Vec<TurnId>,
    /// The match whose turn is being loaded, to be shown once it is there.
    pub(super) wanted: Option<Hit>,
}

/// Where the search of the whole log has got to for the query as it is.
enum Daemon {
    /// Not asked: since when the query has rested, if it is to be.
    Unasked(Option<Instant>),
    /// Asked under `id`, when the Session was `session`.
    Asked {
        id: RequestId,
        query: Query,
        session: Box<Excerpt>,
    },
    /// The answer, merged with the Session as it was then: `session`.
    Answered {
        results: Box<Results>,
        session: Box<Excerpt>,
    },
    /// No answer will come: only the turns held are searched.
    Unreachable,
}

impl Find {
    /// Takes an edit of the query, which `before` was.
    fn edited(&mut self, before: &str, now: Instant) {
        if self.query.text() != before {
            self.search = Search::default();
            self.daemon = Daemon::Unasked(Some(now));
            self.stepped = false;
            self.wanted = None;
        }
    }

    fn walk(&mut self, newer: bool) {
        match &mut self.daemon {
            Daemon::Answered { results, .. } => results.walk(newer),
            _ if newer => self.search.next(),
            _ => self.search.previous(),
        }
        self.stepped = true;
    }

    /// Whether it is still of what is shown: the same agent's same Session, and not closed.
    pub(super) fn outlives(
        &self,
        viewed: Option<Uuid>,
        live: &Excerpt,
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
    pub(super) fn draw(
        &mut self,
        frame: &mut Frame,
        row: Rect,
        (theme, cursor): (UiTheme, CursorStyle),
        focused: bool,
    ) {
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
            self.query.set_cursor(cursor);
            self.query.set_focused(focused);
            self.query.blink();
            self.query.draw(frame, at(label_width, query_width));
        }
    }

    /// The current match and the total, marked while there is more to search, or when only the
    /// turns held can be.
    fn count(&self) -> String {
        if self.query.text().is_empty() {
            return String::new();
        }
        if let Daemon::Answered { results, .. } = &self.daemon {
            return match results.number() {
                Some(number) => format!("{number}/{}", results.total()),
                None => "no matches".to_string(),
            };
        }
        let waiting = matches!(self.daemon, Daemon::Asked { .. });
        let finished = self.search.finished() && !waiting;
        let count = match (self.search.number(), self.search.total()) {
            (Some(number), total) if finished => format!("{number}/{total}"),
            (Some(number), total) => format!("{number}/{total}…"),
            (None, 0) if finished => "no matches".to_string(),
            (None, _) => "searching…".to_string(),
        };
        if matches!(self.daemon, Daemon::Unreachable) {
            format!("{count} partial")
        } else {
            count
        }
    }
}

impl Transcript {
    /// Opens find over what the view shows, in place of any selection. With no view to search,
    /// find is left again.
    pub(super) fn start_find(&mut self) {
        let origin = self.position();
        let Some(drawn) = self.drawn_view() else {
            self.leave_transcript_mode();
            return;
        };
        let theme = self.ui.borrow().select(theme);
        let (viewed, session) = (drawn.viewed, drawn.props.session.id());
        let pane = self.panes.of(viewed);
        let (opened, origin_turns) = (pane.opened.clone(), pane.near.clone());
        let find = Find {
            viewed,
            session,
            query: TextEditor::new(theme).with_clock(self.clock.clone()),
            search: Search::default(),
            daemon: Daemon::Unasked(None),
            stepped: false,
            origin,
            opened,
            origin_turns,
            wanted: None,
        };
        self.doing = Doing::Finding(Box::new(find));
    }

    /// Whether find has text left to search, or a copy turns left to read, which each does a
    /// share of on each Tick.
    pub fn is_searching(&self) -> bool {
        self.gathering || matches!(&self.doing, Doing::Finding(find) if !find.search.finished())
    }

    /// One frame's share of find: asks the Daemon once the query has rested, takes its answer,
    /// and searches the layout on screen. A search no longer wanted is cancelled.
    pub(super) fn tick_find(&mut self) {
        let wanted = matches!(&self.doing, Doing::Finding(find) if !find.query.text().is_empty());
        if !wanted {
            self.agent.borrow_mut().cancel_find();
            return;
        }
        let Some((viewed, width, session)) = self
            .drawn_view()
            .map(|drawn| (drawn.viewed, drawn.props.width, drawn.props.session.clone()))
        else {
            return;
        };
        let now = (self.clock)();
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        let Some(layout) = self.panes.of(viewed).cache.laid_out() else {
            return;
        };
        let mut reveal = find.search.step(&find.query.text(), layout, width);
        // The turn a jump was for is drawn now.
        let wanted = find.wanted.and_then(|hit| hit.0.turn());
        let arrived =
            wanted.is_some_and(|wanted| session.turns().iter().any(|turn| turn.id() == wanted));
        let mut answered = false;
        // A match has come where the answer had none.
        let mut appeared = false;
        match &mut find.daemon {
            Daemon::Unasked(Some(since)) if now.saturating_duration_since(*since) >= PAUSE => {
                // A query too long for the Daemon matches nothing here either.
                find.daemon = match Query::try_from(find.query.text()) {
                    Ok(query) => match self.agent.borrow_mut().find(session.id(), query.clone()) {
                        Some(id) => Daemon::Asked {
                            id,
                            query,
                            session: Box::new(session),
                        },
                        None => Daemon::Unreachable,
                    },
                    Err(_) => Daemon::Unasked(None),
                };
            }
            Daemon::Asked {
                id,
                query,
                session: asked,
            } => {
                let found = self.agent.borrow_mut().take_found(*id);
                match found {
                    Some(Some(found)) => {
                        let mut results = Results::new(query, found, asked);
                        results.merge(&session, &find.search.outside_turns());
                        // A match the user moved to stays; otherwise the newest.
                        let local = find.search.current();
                        results.choose(local.filter(|_| find.stepped));
                        reveal = results.current() != local;
                        answered = true;
                        find.daemon = Daemon::Answered {
                            results: Box::new(results),
                            session: Box::new(session),
                        };
                    }
                    Some(None) => find.daemon = Daemon::Unreachable,
                    None => {}
                }
            }
            Daemon::Answered {
                results,
                session: merged,
            } => {
                if !merged.same(&session) {
                    let none = results.current().is_none();
                    results.merge(&session, &find.search.outside_turns());
                    **merged = session;
                    appeared = none && results.current().is_some();
                }
            }
            Daemon::Unasked(_) | Daemon::Unreachable => {}
        }
        if arrived || answered && reveal {
            self.open_match();
        } else if let Daemon::Answered { results, .. } = &find.daemon {
            if let Some(hit) = results.current() {
                find.search.point(hit, layout, width);
                // It is shown if it is drawn: text arriving opens nothing.
                if appeared && find.search.number().is_some() {
                    self.reveal_match();
                }
            }
        } else if reveal {
            self.reveal_match();
        }
    }

    /// Opens whatever hides the current match of the Daemon's answer, then shows it.
    fn open_match(&mut self) {
        let Some(drawn) = self.drawn_view() else {
            return;
        };
        let (viewed, mut props) = (drawn.viewed, drawn.props.clone());
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        let Daemon::Answered { results, .. } = &find.daemon else {
            return;
        };
        let Some(hit) = results.current() else {
            return;
        };
        let turns = props.session.turns();
        if let Some(turn) = hit.0.turn()
            && turns.iter().all(|held| held.id() != turn)
        {
            find.wanted = Some(hit);
            self.agent
                .borrow_mut()
                .load_around(props.session.id(), turn);
            return;
        }
        find.wanted = None;
        self.agent.borrow_mut().cancel_jump();
        let pane = self.panes.of(viewed);
        loop {
            let opened = &mut pane.opened[props.verbosity as usize];
            props.opened = Some(Arc::clone(opened));
            let Some(hidden) = pane.cache.lay_out(props.clone()).hiding(hit.0) else {
                break;
            };
            // Each turn of the loop opens something new, so it ends.
            if !Arc::make_mut(opened).insert(hidden) {
                break;
            }
        }
        if let Some(layout) = pane.cache.laid_out() {
            find.search.point(hit, layout, props.width);
        }
        self.reveal_match();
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
        if find.search.number().is_none() && !matches!(find.daemon, Daemon::Answered { .. }) {
            return;
        }
        let to = match find.search.reveal(layout, from, height) {
            Position::Latest => layout.hold(from, height, 0),
            held => held,
        };
        self.move_to(to);
    }

    /// Steps to the next match, newer or older, and shows it.
    fn step_match(&mut self, newer: bool) {
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        find.walk(newer);
        if matches!(find.daemon, Daemon::Answered { .. }) {
            self.open_match();
        } else {
            self.reveal_match();
        }
    }

    /// A key while find has the keys: any that is not its own does nothing.
    pub(super) fn find_key(&mut self, key: &KeyEvent) {
        let keys = self.ui.borrow().select(keymap);
        let Doing::Finding(find) = &mut self.doing else {
            return;
        };
        match FindKey::parse(&keys, key) {
            Some(FindKey::Newer) => self.step_match(true),
            Some(FindKey::Older) => self.step_match(false),
            Some(FindKey::Stay) => {
                let viewed = find.viewed;
                self.leave_transcript_mode();
                self.panes.of(viewed).stayed = Some(self.position());
            }
            Some(FindKey::Return) => {
                let (viewed, origin) = (find.viewed, find.origin);
                self.panes.of(viewed).opened = find.opened.clone();
                self.leave_transcript_mode();
                self.return_to(viewed, origin);
            }
            Some(FindKey::PageUp) => self.page(false),
            Some(FindKey::PageDown) => self.page(true),
            Some(FindKey::Edit(edit)) => {
                let before = find.query.text();
                find.query.edit(&edit);
                find.query.reset_cursor();
                find.edited(&before, (self.clock)());
                if find.wanted.is_none() {
                    self.agent.borrow_mut().cancel_jump();
                }
            }
            None => {}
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
        let before = find.query.text();
        // A paste over the input limit inserts nothing.
        let _ = find.query.paste(&line);
        find.query.reset_cursor();
        find.edited(&before, (self.clock)());
        if find.wanted.is_none() {
            self.agent.borrow_mut().cancel_jump();
        }
    }
}
