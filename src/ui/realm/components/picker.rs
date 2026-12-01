//! The Picker: the list of choices drawn where the Status Bar sits while a picker is open. It
//! is set up by an open request in the UI Store, in `on` and never in its draw.
//!
//! The Command Picker (`/`) is an inline picker. The Composer keeps the keyboard and edits the
//! draft; it forwards Up, Down, Enter, Esc, Ctrl-N and Ctrl-P as UI Store requests. The Picker
//! reads its query from the draft token at the Composer Store's cursor, and shows what it is
//! browsing by writing the token back, ahead of what the user had in the draft.

use crate::skills::SkillCatalog;
use crate::ui::realm::components::composer::send_submission;
use crate::ui::realm::slash::catalog::command_catalog;
use crate::ui::realm::slash::{PickerKind, PickerState, render_picker_inline};
use crate::ui::realm::types::{SubmissionSource, UiMsg};
use crate::ui::store::agent::awaiting;
use crate::ui::store::composer::CursorPlacement;
use crate::ui::store::turn::SessionTurnMemo;
use crate::ui::store::ui::{PickerKey, UiAction, picker_requests, theme};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use std::collections::HashSet;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// What the draft shows while the Command Picker is browsing: the query as typed, or the row
/// last moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preview {
    Query,
    Selection,
}

/// What Enter does in the Command Picker. Built-ins take no arguments, so they run at once;
/// Skills and unmatched queries become editable Composer text.
enum Choice {
    RunBuiltin(String),
    Insert(String),
}

/// The Command Picker, with the draft the user had besides the command.
struct CommandPicker {
    state: PickerState,
    /// What follows the command in the draft. Escape puts it back, and a built-in leaves it.
    rest: String,
    preview: Preview,
    /// Values of the built-in rows; every other row is a Skill.
    builtins: HashSet<String>,
    /// The draft the Picker last wrote or read; another one is an edit to take the query from.
    synced: Arc<str>,
}

impl CommandPicker {
    /// The command text a selection commits: the highlighted row, or the literal query when
    /// nothing matches.
    fn committed_token(&self) -> String {
        match self.state.selected_item() {
            Some(item) => format!("/{} ", item.value),
            None => format!("/{}", self.state.query()),
        }
    }

    fn choice(&self) -> Choice {
        match self.state.selected_item() {
            Some(item) if self.builtins.contains(&item.value) => {
                Choice::RunBuiltin(format!("/{}", item.value))
            }
            _ => Choice::Insert(self.committed_token()),
        }
    }
}

/// The command followed by `rest`, separated by a space when needed, and the offset just after
/// the command.
fn compose(token: &str, rest: &str) -> (String, usize) {
    let separator = if rest.is_empty() || token.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    (format!("{token}{separator}{rest}"), token.chars().count())
}

/// The query in `draft` up to `cursor`: what follows the `/` that starts the draft. None when
/// the draft does not start with one.
fn query_at(draft: &str, cursor: usize) -> Option<String> {
    let token: String = draft.chars().take(cursor).collect();
    token.strip_prefix('/').map(str::to_string)
}

pub(crate) struct Picker {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    turn: Shared<SessionTurnMemo>,
    skills: Arc<SkillCatalog>,
    /// How many open requests have been acted on.
    opens_seen: u64,
    commands: Option<CommandPicker>,
}

impl Picker {
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        composer: Shared<ComposerStore>,
        turn: Shared<SessionTurnMemo>,
        skills: Arc<SkillCatalog>,
    ) -> Self {
        Self {
            agent,
            ui,
            composer,
            turn,
            skills,
            opens_seen: 0,
            commands: None,
        }
    }

    /// Rows the picker wants: a row per match, at least one while it is open; none when closed.
    pub(crate) fn desired_height(&self) -> u16 {
        self.commands.as_ref().map_or(0, |picker| {
            u16::try_from(picker.state.visible_items().len().max(1)).unwrap_or(u16::MAX)
        })
    }

    /// Takes in what the UI Store asked for since the last event: an open request, the draft the
    /// user edited, and the keys the Composer forwarded.
    fn sync(&mut self) {
        let requests = self.ui.borrow().select(picker_requests);
        if requests.opens != self.opens_seen {
            self.opens_seen = requests.opens;
            self.commands = None;
            if requests.open == Some(PickerKind::Commands) {
                self.open();
            }
        } else if requests.open != Some(PickerKind::Commands) {
            // Closed elsewhere, such as by a prompt that took the screen.
            self.close();
        }
        if self.commands.is_none() {
            return;
        }
        self.read_edit();
        for key in &requests.keys {
            match key {
                PickerKey::Next => self.step(PickerState::select_next),
                PickerKey::Previous => self.step(PickerState::select_previous),
                PickerKey::Select => self.select(),
                PickerKey::Close => self.close(),
            }
        }
        if !requests.keys.is_empty() {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::PickerKeysHandled(requests.keys.len()));
        }
    }

    /// Opens the Command Picker on the draft: the token at the cursor is the query, and what
    /// follows it is the draft to put back. A draft with no token has the `/` written ahead of it.
    fn open(&mut self) {
        let (draft, cursor) = {
            let composer = self.composer.borrow();
            (composer.draft().clone(), composer.cursor())
        };
        let (query, rest) = match query_at(&draft, cursor) {
            Some(query) => {
                let tail: String = draft.chars().skip(cursor).collect();
                let rest = tail.strip_prefix(' ').unwrap_or(&tail).to_string();
                (query, rest)
            }
            None => (String::new(), draft.to_string()),
        };
        let catalog = command_catalog(&self.skills);
        let mut state = PickerState::new(PickerKind::Commands, catalog.items);
        state.set_query(&query);
        self.commands = Some(CommandPicker {
            state,
            rest,
            preview: Preview::Query,
            builtins: catalog.builtins,
            synced: Arc::from(""),
        });
        self.write(format!("/{query}"));
    }

    /// Shows `token` in the draft ahead of the rest, with the cursor after it.
    fn write(&mut self, token: String) {
        let Some(picker) = self.commands.as_mut() else {
            return;
        };
        let (text, cursor) = compose(&token, &picker.rest);
        let mut composer = self.composer.borrow_mut();
        composer.preview(&text, CursorPlacement::AfterToken(cursor));
        picker.synced = composer.draft().clone();
    }

    /// When the draft is not the one the Picker last wrote, the Composer edited it: the query is
    /// what the draft now says. A draft that no longer starts with a `/` closes the picker.
    fn read_edit(&mut self) {
        let Some(picker) = self.commands.as_ref() else {
            return;
        };
        let (draft, cursor) = {
            let composer = self.composer.borrow();
            (composer.draft().clone(), composer.cursor())
        };
        if Arc::ptr_eq(&draft, &picker.synced) {
            return;
        }
        let query = match picker.preview {
            Preview::Query => query_at(&draft, cursor),
            // The preview is not the query: the edit, a character typed or one deleted, applies
            // to the query the user had typed.
            Preview::Selection => {
                let mut query = picker.state.query().to_string();
                let (before, after) = (picker.synced.chars().count(), draft.chars().count());
                if after > before {
                    query.extend(draft.chars().nth(cursor.saturating_sub(1)));
                    Some(query)
                } else if after < before {
                    query.pop().map(|_| query)
                } else {
                    Some(query)
                }
            }
        };
        let Some(query) = query else {
            self.close();
            return;
        };
        if let Some(picker) = self.commands.as_mut() {
            picker.state.set_query(&query);
            picker.preview = Preview::Query;
        }
        self.write(format!("/{query}"));
    }

    /// Moves the highlight and shows the row in the draft.
    fn step(&mut self, move_selection: fn(&mut PickerState)) {
        let Some(picker) = self.commands.as_mut() else {
            return;
        };
        move_selection(&mut picker.state);
        picker.preview = Preview::Selection;
        let token = picker.committed_token();
        self.write(token);
    }

    /// Enter: a built-in is sent to the Agent and the user's own draft stays; anything else
    /// becomes editable text in the draft.
    fn select(&mut self) {
        if awaiting(self.agent.borrow().state()).is_some() {
            return;
        }
        let Some(picker) = self.commands.take() else {
            return;
        };
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        match picker.choice() {
            Choice::Insert(token) => {
                let (text, cursor) = compose(&token, &picker.rest);
                self.composer
                    .borrow_mut()
                    .edit(&text, CursorPlacement::AfterToken(cursor).offset(&text));
            }
            Choice::RunBuiltin(text) => {
                self.put_back(&picker.rest);
                send_submission(
                    &self.agent,
                    &self.ui,
                    &self.turn,
                    text,
                    SubmissionSource::Picker,
                );
            }
        }
    }

    /// Dismisses the picker and puts the user's draft back, cursor at the start.
    fn close(&mut self) {
        let Some(picker) = self.commands.take() else {
            return;
        };
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        self.put_back(&picker.rest);
    }

    fn put_back(&mut self, draft: &str) {
        self.composer
            .borrow_mut()
            .edit(draft, CursorPlacement::Start.offset(draft));
    }
}

impl Component for Picker {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if let Some(picker) = &self.commands {
            let theme = self.ui.borrow().select(theme);
            render_picker_inline(frame, area, &picker.state, &theme);
        }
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

impl AppComponent<UiMsg, NoUserEvent> for Picker {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        self.sync();
        None
    }
}

#[cfg(test)]
mod tests;
