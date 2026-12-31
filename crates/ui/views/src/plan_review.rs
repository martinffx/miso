use crate::layout::Measure;
use crate::prompt::{Clock, HELD_KEY_DWELL};
use crate::text_editor::{EditAction, TextEditor};
use crate::types::UiMsg;
use miso_core::config::ThemeName;
use miso_core::types::{ApprovalNote, BuildContext, ItemId, NoteError, PlanDecision};
use miso_ui_components::Memo;
use miso_ui_components::theme::colors;
use miso_ui_store::agent::{ItemState, ReviewKey};
use miso_ui_store::ui::{UiAction, active_theme, keymap};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect, text::Line};
use std::time::Instant;
use tuirealm::command::{Cmd, CmdResult, Direction};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers, MouseEventKind, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

mod marks;
mod render;

/// Rows one Ctrl-arrow or wheel notch scrolls the plan.
const SCROLL_STEP: isize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Approve,
    ApproveClear,
    Revise,
}

impl Choice {
    fn up(self) -> Self {
        match self {
            Self::Approve | Self::ApproveClear => Self::Approve,
            Self::Revise => Self::ApproveClear,
        }
    }

    fn down(self) -> Self {
        match self {
            Self::Approve => Self::ApproveClear,
            Self::ApproveClear | Self::Revise => Self::Revise,
        }
    }
}

/// What the plan's rows are built from.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RowsKey {
    review_id: uuid::Uuid,
    width: u16,
    theme: ThemeName,
}

miso_core::same_by_eq!(RowsKey);

/// The review as last drawn, and when its one-second wait began. Keys act only on a drawn review.
#[derive(Clone, Copy)]
struct Drawn {
    review: (ReviewKey, ItemState),
    since: Instant,
    /// Whether each choice, in order, showed some of its label under a row of the plan.
    on_screen: [bool; 3],
}

/// The request the text and highlight belong to, as last reviewed.
struct Reviewed {
    key: ReviewKey,
    /// The `plan` call that asked. A Refresh keeps it; another request has its own.
    request: ItemId,
    path: String,
}

/// Read the whole plan under review, then approve it or send it back.
pub struct PlanReviewView {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    clock: Clock,
    editor: TextEditor,
    theme: ThemeName,
    /// The short name of the user's editor, for the footer.
    editor_name: String,
    /// The plan's rows, each with whether it has a change mark.
    rows: Memo<RowsKey, Vec<(Line<'static>, bool)>>,
    last_seen: Option<marks::LastSeen>,
    highlight: Choice,
    /// The first plan row shown; each draw clamps it.
    scroll: usize,
    /// How many plan rows the last draw showed.
    page: usize,
    drawn: Option<Drawn>,
    reviewed: Option<Reviewed>,
}

impl PlanReviewView {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        clock: Clock,
        editor_name: String,
    ) -> Self {
        let theme = ui.borrow().select(active_theme);
        Self {
            editor: Self::editor(&ui, theme, &clock),
            agent,
            ui,
            clock,
            theme,
            editor_name,
            rows: Memo::new(),
            last_seen: None,
            highlight: Choice::Approve,
            scroll: 0,
            page: 0,
            drawn: None,
            reviewed: None,
        }
    }

    fn editor(ui: &Shared<UiStore>, theme: ThemeName, clock: &Clock) -> TextEditor {
        TextEditor::new(colors(theme).clone())
            .with_keymap(ui.borrow().select(keymap))
            .with_clock(clock.clone())
    }

    /// Brings the local state up to the review on screen, which it returns.
    fn sync(&mut self) -> Option<(ReviewKey, ItemState)> {
        let shown = self.agent.borrow().shown_plan_review();
        let (key, _) = shown?;
        if self.reviewed.as_ref().is_none_or(|last| last.key != key) {
            let (request, path) = self
                .agent
                .borrow()
                .root()
                .and_then(|session| session.plan_review())
                .map(|plan| (plan.tool_item_id, plan.path.clone()))?;
            // Text written about one request must not become the next approval's note.
            let same_plan = self.reviewed.as_ref().is_some_and(|last| {
                last.key.session_id == key.session_id
                    && last.request == request
                    && last.path == path
            });
            if !same_plan {
                self.start_over();
            }
            self.reviewed = Some(Reviewed { key, request, path });
        }
        shown
    }

    fn start_over(&mut self) {
        self.editor = Self::editor(&self.ui, self.theme, &self.clock);
        self.highlight = Choice::Approve;
        self.scroll = 0;
    }

    fn restart_wait(&mut self) {
        let now = (self.clock)();
        if let Some(drawn) = &mut self.drawn {
            drawn.since = now;
        }
    }

    /// Whether the wait is over; a key that comes sooner starts it again, so a held key or the
    /// end of a message being typed cannot approve.
    fn armed(&mut self) -> bool {
        let now = (self.clock)();
        let Some(drawn) = self.drawn else {
            return false;
        };
        let armed = now >= drawn.since + HELD_KEY_DWELL;
        if !armed {
            self.restart_wait();
        }
        armed
    }

    /// Whether a key may answer with `choice`: the wait is over and the choice was on screen.
    /// Off screen, the wait starts again, so a key still held when the frame grows does nothing.
    fn may_decide(&mut self, choice: Choice) -> bool {
        let armed = self.armed();
        let Some(drawn) = self.drawn else {
            return false;
        };
        let shown = drawn.on_screen[choice as usize];
        if !shown {
            self.restart_wait();
        }
        armed && shown
    }

    /// Whether there is text to send with a decision.
    fn typed(&self) -> bool {
        !self.editor.text().trim().is_empty()
    }

    /// Edits the text with an editing key, taking the highlight to it.
    fn type_key(&mut self, action: &EditAction) {
        self.armed();
        self.highlight = Choice::Revise;
        self.editor.edit(action);
        self.editor.reset_cursor();
    }

    /// Moves the text's cursor a row, and says whether there was one to move to.
    fn move_in_text(&mut self, direction: Direction) -> bool {
        let moved = self.editor.edit(&EditAction::Move(direction)) != CmdResult::NoChange;
        self.editor.reset_cursor();
        moved
    }

    /// Up goes through the rows of the text first. Leaving typed text starts the wait again,
    /// even one already over, so a held Up and an Enter cannot approve.
    fn up(&mut self) {
        self.armed();
        let typing = self.highlight == Choice::Revise;
        if typing && self.move_in_text(Direction::Up) {
            return;
        }
        if typing && self.typed() {
            self.restart_wait();
        }
        self.highlight = self.highlight.up();
    }

    fn decide(&mut self, key: ReviewKey, decision: PlanDecision) {
        self.agent.borrow_mut().decide_plan(key, decision);
    }

    /// Asks the Runtime to open the draft in the editor, unless a decision is on its way. The
    /// wait starts again on return, so a key held through the editor cannot approve.
    fn edit(&mut self, (key, state): (ReviewKey, ItemState)) {
        if state == ItemState::Open {
            let request = UiAction::EditPlan(Some(key));
            self.ui.borrow_mut().dispatch(request);
            self.drawn = None;
        }
    }

    /// The typed text as the text of a decision: `None` when it is blank. Text over the limit
    /// is flagged and sends nothing.
    fn note(&mut self) -> Result<Option<ApprovalNote>, NoteError> {
        match ApprovalNote::parse(&self.editor.text()) {
            Ok(note) => Ok(Some(note)),
            Err(NoteError::Empty) => Ok(None),
            Err(error @ NoteError::TooLong) => {
                self.editor.set_limit_error(true);
                Err(error)
            }
        }
    }

    fn approve(&mut self, key: ReviewKey, context: BuildContext) {
        if let Ok(note) = self.note() {
            self.decide(key, PlanDecision::Approve { context, note });
        }
    }

    fn scroll_by(&mut self, rows: isize) {
        self.scroll = self.scroll.saturating_add_signed(rows);
    }

    /// The review a key or a paste acts on: the one on screen.
    fn drawn_review(&mut self) -> Option<(ReviewKey, ItemState)> {
        let review = self.sync()?;
        // Input that arrives before the review is drawn was meant for something else.
        let drawn = self.drawn.filter(|drawn| drawn.review.0 == review.0)?;
        // Sent, or reopened after a failure: the next draw starts a new wait.
        if drawn.review != review {
            self.drawn = None;
        }
        Some(review)
    }

    fn on_key(&mut self, key: &KeyEvent) {
        let Some(review) = self.drawn_review() else {
            return;
        };
        let address = review.0;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain = key.modifiers.is_empty();
        let shift = key.modifiers == KeyModifiers::SHIFT;
        let typing = self.highlight == Choice::Revise;
        let page = isize::try_from(self.page.max(1)).unwrap_or(isize::MAX);
        match key.code {
            Key::Char('c' | 'C') if ctrl => self.decide(address, PlanDecision::Dismiss),
            Key::Char('g' | 'G') if ctrl => self.edit(review),
            Key::Esc => self.decide(address, PlanDecision::Dismiss),
            Key::Up if ctrl => self.scroll_by(-SCROLL_STEP),
            Key::Down if ctrl => self.scroll_by(SCROLL_STEP),
            Key::PageUp => self.scroll_by(-page),
            Key::PageDown => self.scroll_by(page),
            Key::Up if plain => self.up(),
            Key::Down if plain => {
                self.armed();
                if typing {
                    self.move_in_text(Direction::Down);
                } else {
                    self.highlight = self.highlight.down();
                }
            }
            Key::BackTab if plain || shift => self.approve_with_note(address),
            Key::Tab if shift => self.approve_with_note(address),
            Key::Enter if plain => self.enter(address),
            Key::Char(digit @ '1'..='3') if plain && !typing && !self.typed() => {
                self.digit(address, digit);
            }
            Key::Home if !typing => self.scroll = 0,
            Key::End if !typing => self.scroll = usize::MAX,
            _ => match self.editor.action(key) {
                Some(action) => self.type_key(&action),
                // It may begin a Key Sequence, such as `<leader>1`, whose digit would approve.
                None => self.restart_wait(),
            },
        }
    }

    /// Shift+Tab: approve in this context with the typed text, which it needs.
    fn approve_with_note(&mut self, key: ReviewKey) {
        if self.may_decide(self.highlight)
            && let Ok(Some(note)) = self.note()
        {
            let context = BuildContext::Keep;
            let note = Some(note);
            self.decide(key, PlanDecision::Approve { context, note });
        }
    }

    fn enter(&mut self, key: ReviewKey) {
        if !self.may_decide(self.highlight) {
            return;
        }
        match self.highlight {
            Choice::Approve => self.approve(key, BuildContext::Keep),
            Choice::ApproveClear => self.approve(key, BuildContext::Clear),
            Choice::Revise => {
                if let Ok(Some(note)) = self.note() {
                    self.decide(key, PlanDecision::Revise(note));
                }
            }
        }
    }

    /// `1` or `2` on an Approve choice with no text typed: once the wait is over, picks that
    /// choice and answers with it. `3` highlights Revise at any time, as that sends nothing.
    fn digit(&mut self, key: ReviewKey, digit: char) {
        let armed = self.armed();
        if digit == '3' {
            self.highlight = Choice::Revise;
            return;
        }
        if !armed {
            return;
        }
        let (choice, context) = match digit {
            '1' => (Choice::Approve, BuildContext::Keep),
            _ => (Choice::ApproveClear, BuildContext::Clear),
        };
        self.highlight = choice;
        if self.may_decide(choice) {
            self.approve(key, context);
        }
    }

    fn on_paste(&mut self, text: &str) {
        if self.drawn_review().is_none() {
            return;
        }
        self.armed();
        self.highlight = Choice::Revise;
        self.editor.paste(text);
        self.editor.reset_cursor();
    }
}

impl Measure for PlanReviewView {
    /// The review takes the whole frame.
    fn desired_height(&mut self, _width: u16) -> u16 {
        u16::MAX
    }
}

impl Component for PlanReviewView {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.draw(frame, area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        // Another prompt has the keys: the review is to be seen again before a key counts.
        if attr == Attribute::Focus && value == AttrValue::Flag(false) {
            self.drawn = None;
        }
    }

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for PlanReviewView {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        if crate::footer_selection::dismiss(&self.ui, event) {
            return None;
        }
        match event {
            Event::Keyboard(key) => self.on_key(key),
            Event::Paste(text) => self.on_paste(text),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll_by(-SCROLL_STEP),
                MouseEventKind::ScrollDown => self.scroll_by(SCROLL_STEP),
                _ => {}
            },
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests;
