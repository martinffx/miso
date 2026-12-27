//! The question prompt: one tab per question of an asked question call, drawn by the shared
//! [`PromptPanel`].
//!
//! The adapter selects the question to show, and why the Agent did not apply its reply, from the
//! Agent Store. Answers are kept here until every tab has one; then a single [`QuestionResponse`]
//! goes out through the Agent Store. There is no review step and no way to skip a question. Esc
//! declines the whole call. Drafts are dropped when the root Session id changes.

use crate::layout::Measure;
use std::collections::{BTreeMap, HashMap};

use super::prompt::{BodyLine, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState};
use crate::interrupt::{InterruptSource, Interrupter};
use crate::types::UiMsg;
use miso_core::protocol::{QuestionId, QuestionResponse};
use miso_core::question::{QuestionReply, QuestionSelection, ValidatedQuestionRequest};
use miso_core::types::Session;
use miso_core::types::normalize_note;
use miso_ui_components::text::sanitize_terminal_text;
use miso_ui_store::agent::{
    AGENT_COMMAND_CHANNEL_CLOSED_ERROR, ReplyOutcome, prompt_head, question_failure,
};
use miso_ui_store::agent::{ItemState, WaitingQuestion};
use miso_ui_store::turn::{TurnSummary, write_turn};
use miso_ui_store::ui::{active_theme, keymap};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::KeyEvent;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

const NONE_OF_THE_ABOVE: &str = "None of the above";

pub struct QuestionPrompt {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    interrupter: Interrupter,
    panel: PromptPanel<usize>,
    /// The question `sync` last turned into tabs, so a republish of it changes nothing.
    pushed: Option<(WaitingQuestion, ItemState)>,
    /// The failure text `sync` last applied, so the same text is applied once.
    failure_seen: Option<(QuestionId, String)>,
    /// The root Session the drafts belong to.
    root: Option<uuid::Uuid>,
    current: Option<(QuestionId, ValidatedQuestionRequest)>,
    /// What the user answered per question call, kept while another call is shown. A
    /// [`QuestionId`] names its session, so a new session never finds an older one's answers;
    /// a new Session forgets them (`forget_other_sessions`).
    states: HashMap<QuestionId, Answers>,
    sent: bool,
}

#[derive(Default)]
struct Answers {
    /// What the user answered, by question index.
    answers: BTreeMap<usize, QuestionSelection>,
    /// The tab that shows the error the agent gave when it refused the reply: the tab answered
    /// last, or the first when none was (a refused decline).
    rejected: Option<(usize, String)>,
    last_answered: Option<usize>,
}

impl QuestionPrompt {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        clock: super::prompt::Clock,
        interrupter: Interrupter,
    ) -> Self {
        let (active, keymap) = {
            let ui = ui.borrow();
            (ui.select(active_theme), ui.select(keymap))
        };
        Self {
            agent,
            ui,
            interrupter,
            panel: PromptPanel::new(active, clock).with_keymap(keymap),
            pushed: None,
            failure_seen: None,
            root: None,
            current: None,
            states: HashMap::new(),
            sent: false,
        }
    }

    /// Follows the stores: the theme, the root Session (a new one drops the drafts), the question
    /// the head shows when it differs from the last one, and the failure text of the Agent's
    /// refusal of it when that is new. A head with no question leaves the tabs as they are.
    fn sync(&mut self) {
        let active = self.ui.borrow().select(active_theme);
        self.panel.follow_theme(active);
        let (root, shown) = {
            let agent = self.agent.borrow();
            let shown = prompt_head(agent.state()).and_then(|head| head.shown_question().cloned());
            (agent.select(Session::id), shown)
        };
        if root != self.root {
            self.root = root;
            if let Some(id) = root {
                self.forget_other_sessions(id);
            }
        }
        if let Some(shown) = shown
            && self.pushed.as_ref() != Some(&shown)
        {
            self.set_question(&shown.0, shown.1);
            self.pushed = Some(shown);
        }
        let failure = {
            let agent = self.agent.borrow();
            self.current.as_ref().and_then(|(id, _)| {
                question_failure(agent.state(), id.tool_item_id)
                    .map(|error| (*id, error.to_owned()))
            })
        };
        let seen = self
            .failure_seen
            .as_ref()
            .map(|(id, error)| (*id, error.as_str()));
        if failure.as_ref().map(|(id, error)| (*id, error.as_str())) != seen {
            if let Some((id, error)) = &failure {
                self.fail(id, error);
            }
            self.failure_seen = failure;
        }
    }

    /// Shows `question`. Answers already given to it are kept, even after another call was
    /// shown in between; highlights and notes start fresh when it is a different call.
    fn set_question(&mut self, question: &WaitingQuestion, state: ItemState) {
        if self.current.as_ref().map(|(id, _)| id) != Some(&question.id) {
            self.panel.clear();
            // Restore what was answered, so sending again repeats the same reply.
            if let Some(kept) = self.states.get(&question.id) {
                for (index, selection) in &kept.answers {
                    let Some(asked) = question.request.questions.get(*index) else {
                        continue;
                    };
                    let (highlight, note) = match selection {
                        QuestionSelection::Option { option_index, note } => {
                            (*option_index, note.clone())
                        }
                        QuestionSelection::None { note } => (asked.options.len(), note.clone()),
                    };
                    self.panel
                        .set_draft(*index, highlight, note.unwrap_or_default());
                }
            }
        }
        self.current = Some((question.id, question.request.clone()));
        self.sent = state == ItemState::Sent;
        self.refresh();
    }

    /// Forgets the answers to every question not asked in session `session_id`, so the drafts
    /// of a Session that was replaced do not outlive it.
    fn forget_other_sessions(&mut self, session_id: uuid::Uuid) {
        self.states.retain(|id, _| id.session_id == session_id);
    }

    /// The agent refused the reply to question `id`. Its last answered tab (the first when none
    /// was answered, as after a refused decline) shows `error` and can be answered again; every
    /// draft is kept.
    fn fail(&mut self, id: &QuestionId, error: &str) {
        let state = self.states.entry(*id).or_default();
        state.rejected = Some((
            state.last_answered.unwrap_or(0),
            sanitize_terminal_text(error),
        ));
        if self
            .current
            .as_ref()
            .is_some_and(|(current, _)| current == id)
        {
            self.sent = false;
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        let Some((id, request)) = &self.current else {
            return;
        };
        let state = self.states.get(id);
        let tabs = request
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let header = question
                    .header
                    .as_deref()
                    .map_or_else(|| format!("Question {}", index + 1), sanitize_terminal_text);
                // The recorded answer is marked apart from the highlight, which can move on an
                // answered tab without changing what will be sent.
                let recorded = state.and_then(|state| match state.answers.get(&index)? {
                    QuestionSelection::Option { option_index, .. } => Some(*option_index),
                    QuestionSelection::None { .. } => Some(question.options.len()),
                });
                let mark = |position: usize, label: &str| {
                    if recorded == Some(position) {
                        format!("{label} ✔")
                    } else {
                        label.to_owned()
                    }
                };
                let mut options: Vec<PromptOption> = question
                    .options
                    .iter()
                    .enumerate()
                    .map(|(position, option)| PromptOption {
                        label: mark(position, &option.label),
                        description: option.description.clone(),
                    })
                    .collect();
                options.push(PromptOption {
                    label: mark(question.options.len(), NONE_OF_THE_ABOVE),
                    description: None,
                });
                let rejected = state.and_then(|state| state.rejected.as_ref());
                let state = match rejected {
                    _ if self.sent => TabState::Sent,
                    Some((rejected, error)) if *rejected == index => {
                        TabState::Rejected(error.clone())
                    }
                    _ if state.is_some_and(|state| state.answers.contains_key(&index)) => {
                        TabState::Answered
                    }
                    _ => TabState::Open,
                };
                PromptTab {
                    key: index,
                    label: header.clone(),
                    banner: None,
                    body: vec![BodyLine::strong(question.question.clone())],
                    // The question's first line says what is being asked.
                    required_lines: 1,
                    options,
                    state,
                }
            })
            .collect();
        self.panel.set_tabs("Question", tabs);
    }

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
        self.sync();
        let Some(outcome) = self.panel.on_key(key) else {
            return;
        };
        match outcome {
            PanelOutcome::Commit { key, option, note } => self.answer(key, option, &note),
            // Before the tab was drawn the key was meant for the composer, not for a question
            // nobody has seen.
            PanelOutcome::Interrupt if !self.panel.is_drawn() => {
                let source = if key.code == tuirealm::event::Key::Esc {
                    InterruptSource::Esc
                } else {
                    InterruptSource::CtrlC
                };
                self.interrupter.press(source, false);
            }
            PanelOutcome::Interrupt => self.decline(),
        }
    }

    fn answer(&mut self, index: usize, option: usize, note: &str) {
        let Some((id, request)) = self.current.as_ref() else {
            return;
        };
        let Some(question) = request.questions.get(index) else {
            return;
        };
        let count = question.options.len();
        // The editor enforces the length limit, so only a blank note normalizes to `None`.
        let note = normalize_note(Some(note.to_owned())).ok().flatten();
        let selection = if option == count {
            QuestionSelection::None { note }
        } else {
            QuestionSelection::Option {
                option_index: option,
                note,
            }
        };
        let state = self.states.entry(*id).or_default();
        state.answers.insert(index, selection);
        state.last_answered = Some(index);
        state.rejected = None;

        if state.answers.len() < request.questions.len() {
            self.refresh();
            return;
        }
        let answers = request
            .questions
            .iter()
            .enumerate()
            .filter_map(|(index, question)| {
                Some((question.id.clone(), state.answers.get(&index)?.clone()))
            })
            .collect();
        let response = QuestionResponse {
            id: *id,
            reply: QuestionReply::Answered { answers },
        };
        self.refresh();
        self.reply(response)
    }

    fn decline(&mut self) {
        if self.sent {
            return;
        }
        let Some((id, _)) = self.current.as_ref() else {
            return;
        };
        self.reply(QuestionResponse {
            id: *id,
            reply: QuestionReply::Declined {},
        })
    }

    /// Sends `response` through the Agent Store. The failure text is read again afterwards: a
    /// reply that failed again with the same text is shown again, and one that was sent clears
    /// it. A declined question the Agent could not hear is hidden, and the turn shows why.
    fn reply(&mut self, response: QuestionResponse) {
        let outcome = self.agent.borrow_mut().reply(response);
        self.failure_seen = None;
        self.sync();
        if outcome == (ReplyOutcome::Failed { declined: true }) {
            write_turn(
                &self.agent,
                &self.ui,
                TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into()),
            );
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
    }

    #[cfg(test)]
    pub(crate) fn without_dwell(mut self) -> Self {
        self.panel.set_dwell(std::time::Duration::ZERO);
        self
    }
}

impl Measure for QuestionPrompt {
    /// A prompt opened since the last call is rebuilt first, so the frame it opens in measures
    /// the fresh panel.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for QuestionPrompt {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.sync();
        self.panel.view(frame, area);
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

impl AppComponent<UiMsg, NoUserEvent> for QuestionPrompt {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        if crate::footer_selection::dismiss(&self.ui, event) {
            return None;
        }
        let key = event.as_keyboard()?;
        self.on_key(key);
        None
    }
}

#[cfg(test)]
mod tests;
