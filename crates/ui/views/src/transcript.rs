//! The Transcript Component: the Viewed Agent's whole Session over the area it is given, main's
//! under the startup banner and a Subagent's under its prompt. Fullscreen Mode draws both, and
//! keeps the bottom row for the follow control; Scrollback Mode draws a Subagent's alone.
//! In Fullscreen Mode the mouse selects in it too (`mouse_selection`), and so do the keys in
//! select mode (`select_mode`). Its text is searched there as well (`find`).
//! A click on the banner's logo plays its animation once, over the laid out text, which holds its
//! still frame.

mod find;
mod mouse_selection;
mod select_mode;

use self::find::Find;
pub(super) use self::find::FindKey;
use self::mouse_selection::{ActiveSelection, Click};
pub(super) use self::select_mode::SelectKey;
use crate::clipboard::SharedClipboard;
use crate::prompt::{Clock, system_clock};
use crate::theme;
use crate::types::UiMsg;
use miso_core::identity::{same_map, same_vec_by};
use miso_core::types::Session;
use miso_ui_components::agent_header::{TickReprojectionMemo, session_needs_tick_reprojection};
use miso_ui_components::banner;
use miso_ui_components::logo::{self, Pose};
use miso_ui_components::projection::{Opened, Verbosity};
use miso_ui_components::transcript::cache::{TranscriptCache, TranscriptProps};
use miso_ui_components::transcript::follow_control::FollowControl;
use miso_ui_components::transcript::position::Position;
use miso_ui_store::agent::{SubmissionSource, awaiting, child};
use miso_ui_store::screen::{Keys, Screen, current};
use miso_ui_store::turn::SessionTurns;
use miso_ui_store::ui::{
    DisplayMode, UiAction, cursor_style, display_mode, inspected, key_hints, phase, terminal_size,
    transcript_mode, transcript_position, verbosity,
};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;
use uuid::Uuid;

/// Rows PgUp and PgDn move in Scrollback Mode.
const SCROLLBACK_PAGE: u16 = 10;
/// Rows of the view a page keeps in sight in Fullscreen Mode.
const PAGE_OVERLAP: u16 = 2;

/// It selects its props in its draw and reads its Position from the UI Store's transcript slice.
/// It never has the focus: the Composer does, and the Application hands it every event. While
/// the Composer has the keys, PgUp and PgDn scroll, and Enter follows the output once a message
/// to the viewed child is sent; Home and End are the Composer's. In select mode the keys that
/// move and mark are its own, and in find those of the query and its matches. The mouse answers to where the last draw put the view, whoever has the
/// keys.
pub struct Transcript {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    /// Main's and the Viewed Subagent's, so a visit to a child lays out nothing of main again.
    panes: Panes,
    /// What the last draw showed, or `None` when it showed no transcript.
    drawn: Option<Drawn>,
    doing: Doing,
    /// Whether select mode or find had the keys before the event at hand. The Component with the focus
    /// gets a key first, so one that starts either, or closes what had the keys over it,
    /// reaches the Transcript with the keys already its own.
    had_keys: bool,
    /// The last press in the view, which the next one may repeat.
    last_click: Option<Click>,
    clipboard: SharedClipboard,
    clock: Clock,
    /// When the logo was last clicked, which its animation is timed from.
    logo_clicked: Option<Instant>,
}

/// What it is doing besides being read, one thing at a time.
#[derive(Default)]
enum Doing {
    #[default]
    Reading,
    /// With the mouse, or in select mode.
    Selecting(ActiveSelection),
    Finding(Box<Find>),
}

impl Doing {
    fn selection(&self) -> Option<&ActiveSelection> {
        match self {
            Self::Selecting(selecting) => Some(selecting),
            Self::Reading | Self::Finding(_) => None,
        }
    }

    fn selection_mut(&mut self) -> Option<&mut ActiveSelection> {
        match self {
            Self::Selecting(selecting) => Some(selecting),
            Self::Reading | Self::Finding(_) => None,
        }
    }
}

#[derive(Default)]
struct Panes {
    root: Pane,
    child: Pane,
    level: Verbosity,
}

impl Panes {
    fn of(&mut self, viewed: Option<Uuid>) -> &mut Pane {
        match viewed {
            None => &mut self.root,
            Some(_) => &mut self.child,
        }
    }
}

/// What is kept for one of the two views between draws.
#[derive(Default)]
struct Pane {
    cache: TranscriptCache,
    session: Option<Uuid>,
    /// Each level remembers its own clicks until the pane changes Session.
    opened: [Arc<HashSet<Opened>>; Verbosity::ALL.len()],
    /// Whether a reasoning item is running, scanned once per turns vector.
    needs_tick: TickReprojectionMemo,
    /// What the view showed when it was held: more than that is new activity.
    held_since: Option<Session>,
    /// Where Enter in find or a click left the view held, even when the end is visible.
    stayed: Option<Position>,
}

/// Whether `now` has put out more than `since`: a turn, or the live output of a running tool,
/// which no turn carries.
fn new_output(since: &Session, now: &Session) -> bool {
    !same_vec_by(since.turns(), now.turns(), Arc::ptr_eq)
        || !same_map(since.live().tool_progress(), now.live().tool_progress())
}

#[derive(Clone)]
struct Drawn {
    /// The Subagent shown, `None` for main.
    viewed: Option<Uuid>,
    position: Position,
    /// Rows of the transcript, without the follow control.
    height: u16,
    /// What was laid out, which is what a press selects from.
    props: TranscriptProps,
    /// Whether a selection had pinned it, so that more may have arrived than it shows.
    pinned: bool,
    /// The held Position the draw showed to the end, which the next Tick turns into `Latest`.
    reached_end: Option<Position>,
    /// Where the pointer reaches the view, follow control included; empty in Scrollback Mode and
    /// while a Modal has the input.
    pointer: Rect,
    /// The follow control's row while it has words.
    control: Option<Rect>,
}

impl Transcript {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            panes: Panes::default(),
            drawn: None,
            doing: Doing::default(),
            had_keys: false,
            last_click: None,
            clipboard: SharedClipboard::default(),
            clock: system_clock(),
            logo_clicked: None,
        }
    }

    /// Copies a selection to `clipboard`.
    pub fn with_clipboard(mut self, clipboard: SharedClipboard) -> Self {
        self.clipboard = clipboard;
        self
    }

    /// Times clicks and the logo by `clock` instead of the wall clock.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Puts the startup banner over main's transcript.
    pub fn set_banner(&mut self, lines: Vec<Line<'static>>) {
        self.panes.root.cache.set_banner(lines);
    }

    /// All of main's rows, under the banner as it was first drawn, at the width and Verbosity in
    /// force, whatever the view shows: what `flush_on_exit` prints.
    pub fn exit_rows(&mut self) -> Vec<Line<'static>> {
        let root = &mut self.panes.root;
        transcript_props(&self.agent, &self.ui, None, root)
            .map(|props| root.cache.every_row(props))
            .unwrap_or_default()
    }

    /// A release after a level change can land on a different header.
    fn observe_level(&mut self) {
        let level = self.ui.borrow().select(verbosity);
        if self.panes.level != level {
            self.panes.level = level;
            self.last_click = None;
        }
    }

    fn position(&self) -> Position {
        self.ui.borrow().select(transcript_position)
    }

    fn read_from(&self, position: Position) {
        self.ui.borrow_mut().dispatch(UiAction::ReadFrom(position));
    }

    /// The last draw, if it showed the agent that is viewed now.
    fn drawn_view(&self) -> Option<&Drawn> {
        let viewed = self.ui.borrow().select(inspected);
        self.drawn.as_ref().filter(|drawn| drawn.viewed == viewed)
    }

    /// Moves a page, `down` or up, through what the last draw showed. Before the first draw of a
    /// view, and after the viewed agent changed, there is nothing to move through.
    fn page(&mut self, down: bool) {
        let Some(height) = self.drawn_view().map(|drawn| drawn.height) else {
            return;
        };
        let rows = match self.ui.borrow().select(display_mode) {
            DisplayMode::Scrollback => SCROLLBACK_PAGE,
            DisplayMode::Fullscreen => height.saturating_sub(PAGE_OVERLAP).max(1),
        };
        let rows = isize::try_from(rows).unwrap_or(isize::MAX);
        self.scroll(if down { rows } else { -rows });
    }

    /// Moves `rows` down, or up when negative, through what the last draw of this view showed.
    /// Over a selection, what one had pinned, or a find, it never follows: more may have
    /// arrived, and a match would move away.
    fn scroll(&mut self, rows: isize) {
        let Some(drawn) = self.drawn_view() else {
            return;
        };
        let (viewed, height, pinned) = (drawn.viewed, drawn.height, drawn.pinned);
        let from = self.position();
        let Some(layout) = self.panes.of(viewed).cache.laid_out() else {
            return;
        };
        let to = if pinned || self.ui.borrow().select(transcript_mode).is_some() {
            layout.hold(from, height, rows)
        } else {
            layout.scroll(from, height, rows)
        };
        self.move_to(to);
    }

    /// Reads the view from `to`, recording what a view that followed had shown: every move that
    /// may hold the view goes through here.
    fn move_to(&mut self, to: Position) {
        if self.position() == Position::Latest
            && let Some(drawn) = self.drawn_view().cloned()
        {
            self.panes.of(drawn.viewed).held_since = Some(drawn.props.session);
        }
        self.read_from(to);
    }

    fn screen(&self) -> Screen {
        let agent = self.agent.borrow();
        self.ui.borrow().select(|ui| current(&agent, ui))
    }

    /// Whether a message to the viewed child was just sent and awaits its answer.
    fn sent_to_viewed(&self) -> bool {
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return false;
        };
        awaiting(self.agent.borrow().state()).is_some_and(|awaiting| {
            matches!(
                awaiting.source,
                SubmissionSource::Composer { agent: Some(to), .. } if to == viewed
            )
        })
    }
}

/// Selector: the props for the Subagent `viewed`, or main's for `None`; `None` when there is no
/// such Session. The tick is passed only while it animates something, so idle ticks change
/// nothing.
fn transcript_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    viewed: Option<Uuid>,
    pane: &mut Pane,
) -> Option<TranscriptProps> {
    let agent = agent.borrow();
    let ui = ui.borrow();
    let (phase, (width, _), theme, verbosity) = (
        ui.select(phase),
        ui.select(terminal_size),
        ui.select(theme),
        ui.select(verbosity),
    );
    let (session, settled, clock_secs) = match viewed {
        Some(id) => {
            let view = child(agent.state(), id)?;
            // A Subagent's running shell shows no timer.
            (view.session(), view.outcome().is_some(), None)
        }
        None => {
            let root = agent.root()?;
            (root, false, ui.select(|ui| ui.shell_clock_secs(root)))
        }
    };
    if pane.session != Some(session.id()) {
        pane.session = Some(session.id());
        pane.opened = Default::default();
        pane.stayed = None;
    }
    let animates = !settled
        && *pane.needs_tick.get(SessionTurns::of(session), |_| {
            session_needs_tick_reprojection(session)
        });
    Some(TranscriptProps {
        session: session.clone(),
        theme,
        width,
        thinking_tick: if animates { phase } else { 0 },
        verbosity,
        opened: (ui.select(display_mode) == DisplayMode::Fullscreen)
            .then(|| pane.opened[verbosity as usize].clone()),
        clock_secs,
        thinking_clock_secs: (animates && verbosity == Verbosity::Quiet)
            .then(|| ui.select(|ui| ui.now.timestamp())),
        send_key: ui.select(key_hints).send_queued,
    })
}

impl Component for Transcript {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.observe_level();
        let previous = self.drawn.take();
        let screen = self.screen();
        self.had_keys = screen.keys == Keys::Transcript;
        let modal = screen.modal_picker;
        // A Modal and what covers the whole frame take the screen over, which ends a mouse
        // selection. Select mode and find return when they go.
        if (area.height == 0 || modal)
            && self
                .doing
                .selection()
                .is_some_and(|selecting| !selecting.has_cursor())
        {
            self.doing = Doing::Reading;
        }
        // Given no area while it is not shown.
        if area.height == 0 {
            return;
        }
        let viewed = self.ui.borrow().select(inspected);
        let fullscreen = self.ui.borrow().select(display_mode) == DisplayMode::Fullscreen;
        if viewed.is_none() && !fullscreen {
            return;
        }
        let position = self.position();
        let theme = self.ui.borrow().select(theme);
        let takes_pointer = fullscreen && !modal;
        let pointer = if takes_pointer { area } else { Rect::default() };
        let mode = self.ui.borrow().select(transcript_mode);
        let pane = self.panes.of(viewed);
        let Some(live) = transcript_props(&self.agent, &self.ui, viewed, pane) else {
            return;
        };
        // A resize can put another header under a stationary pointer between press and release.
        if previous.is_none_or(|drawn| {
            drawn.props.session.id() != live.session.id()
                || drawn.pointer != pointer
                || drawn.props.width != live.width
        }) {
            self.last_click = None;
        }
        self.doing = match std::mem::take(&mut self.doing) {
            Doing::Selecting(selecting) if selecting.outlives(viewed, &live.session, mode) => {
                Doing::Selecting(selecting)
            }
            Doing::Finding(find) if find.outlives(viewed, &live.session, mode) => {
                Doing::Finding(find)
            }
            _ => Doing::Reading,
        };
        // The next event tells the UI Store of a selection let go of here.
        if let Some(selecting) = self.doing.selection_mut()
            && !selecting.resize(&mut pane.cache, live.width)
        {
            self.doing = Doing::Reading;
        }
        let (props, pinned) = match self.doing.selection() {
            Some(selecting) => (selecting.selection.pinned.clone(), true),
            None => (live.clone(), false),
        };
        // A press that has selected nothing yet pins the view, and changes nothing else.
        let selected = mode.is_some() && pinned;
        // Fullscreen Mode keeps the bottom row for the follow control.
        let height = area.height - u16::from(fullscreen);
        let layout = pane.cache.lay_out(props.clone());
        frame.render_widget(
            Paragraph::new(layout.rows(position, height)),
            Rect { height, ..area },
        );
        let held = position != Position::Latest;
        let at_end = !layout.more_below(position, height);
        // Painted before a selection or a match is lit over it, and still while there is one.
        if viewed.is_none() {
            let pose = match (&self.doing, self.logo_clicked) {
                (Doing::Reading, Some(clicked)) => {
                    logo::pose_at((self.clock)().saturating_duration_since(clicked))
                }
                _ => Pose::REST,
            };
            let rows = layout.banner_rows(position, height);
            let area = Rect { height, ..area };
            banner::paint_logo(frame.buffer_mut(), area, rows, pose, &theme);
        }
        if let Some(selecting) = self.doing.selection() {
            let reversed = Style::default().add_modifier(Modifier::REVERSED);
            for cells in selecting.highlighted(&mut pane.cache, position, height) {
                let cells = Rect {
                    x: area.x + cells.x,
                    y: area.y + cells.y,
                    ..cells
                };
                frame.buffer_mut().set_style(cells, reversed);
            }
        }
        let finding = matches!(self.doing, Doing::Finding(_));
        if let Doing::Finding(find) = &self.doing
            && let Some(layout) = pane.cache.laid_out()
        {
            find.light(frame, Rect { height, ..area }, layout, position, &theme);
        }
        if !held {
            pane.held_since = None;
        }
        // Find moves the view about and Esc returns it, so only a move made outside it forgets.
        if !finding && pane.stayed != Some(position) {
            pane.stayed = None;
        }
        let stayed = pane.stayed == Some(position);
        // Whether following again would change anything the user sees or was told.
        let behind = held && (!at_end || stayed);
        let mut clickable = None;
        if fullscreen {
            let arrived = pane
                .held_since
                .as_ref()
                .is_some_and(|since| new_output(since, &live.session));
            // What arrives during a selection is not drawn, even at the end of what is.
            let control = if arrived && (selected || behind) {
                FollowControl::NewActivity
            } else if behind {
                FollowControl::BackToBottom
            } else {
                FollowControl::Following
            };
            let row = Rect {
                y: area.y + height,
                height: 1,
                ..area
            };
            // Find's query takes the follow control's row.
            if let Doing::Finding(find) = &mut self.doing {
                let cursor = self.ui.borrow().select(cursor_style);
                find.draw(frame, row, (theme.clone(), cursor), self.had_keys);
            } else {
                frame.render_widget(Paragraph::new(control.line(&theme)), row);
                clickable = (takes_pointer && control != FollowControl::Following).then_some(row);
            }
        }
        self.drawn = Some(Drawn {
            viewed,
            position,
            height,
            props,
            pinned,
            // A selection and a find hold the view wherever it is.
            reached_end: (held && at_end && !stayed && !selected && !finding).then_some(position),
            pointer,
            control: clickable,
        });
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for Transcript {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        // Two key events can restore the same level before the next draw.
        self.observe_level();
        self.settle_mode();
        if matches!(ev, Event::Keyboard(_) | Event::Paste(_)) {
            if self.screen().keys == Keys::Transcript
                && crate::footer_selection::dismiss(&self.ui, ev)
            {
                return None;
            }
            self.abandon_press();
        }
        match ev {
            Event::Tick => {
                self.tick_selection();
                self.tick_find();
                // A key since that draw moved the Position, which the Tick then leaves alone.
                let reached_end = self.drawn_view().and_then(|drawn| drawn.reached_end);
                if reached_end == Some(self.position())
                    && self.panes.of(self.ui.borrow().select(inspected)).stayed != reached_end
                    && self.ui.borrow().select(transcript_mode).is_none()
                {
                    self.read_from(Position::Latest);
                }
            }
            // A prompt or a Modal that has the keys owns PgUp and PgDn itself.
            Event::Keyboard(key) => match self.screen().keys {
                Keys::Composer if key.modifiers.is_empty() => match key.code {
                    Key::Enter if self.sent_to_viewed() => self.read_from(Position::Latest),
                    Key::PageUp => self.page(false),
                    Key::PageDown => self.page(true),
                    _ => {}
                },
                Keys::Transcript if self.had_keys => match self.doing {
                    Doing::Finding(_) => self.find_key(key),
                    Doing::Reading | Doing::Selecting(_) => self.select_key(key),
                },
                _ => {}
            },
            Event::Paste(text) if self.had_keys && self.screen().keys == Keys::Transcript => {
                self.find_paste(text);
            }
            Event::Mouse(mouse) => self.point(*mouse),
            _ => {}
        }
        self.had_keys = self.screen().keys == Keys::Transcript;
        None
    }
}

#[cfg(test)]
mod tests;
