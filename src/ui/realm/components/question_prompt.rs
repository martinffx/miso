//! The question prompt: one tab per question of an asked question call, drawn by the shared
//! [`PromptPanel`].
//!
//! Answers are kept here until every tab has one; then a single [`QuestionResponse`] goes out.
//! There is no review step and no way to skip a question. Esc declines the whole call.

use std::collections::{BTreeMap, HashMap};

use super::prompt::{
    BodyLine, PanelOutcome, PromptEvent, PromptOption, PromptPanel, PromptTab, TabState, prompt_msg,
};
use crate::agent::protocol::{QuestionId, QuestionResponse};
use crate::agent::question::{QuestionReply, QuestionSelection, ValidatedQuestionRequest};
use crate::agent::types::normalize_note;
use crate::ui::realm::prompts::{ItemState, WaitingQuestion};
use crate::ui::realm::types::{InterruptSource, UiMsg};
use crate::ui::store::Shared;
use crate::ui::theme::UiTheme;
use crate::ui::views::text::sanitize_terminal_text;
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::KeyEvent;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

const NONE_OF_THE_ABOVE: &str = "None of the above";

pub(crate) struct QuestionPrompt {
    panel: PromptPanel<usize>,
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
    pub(crate) fn new(theme: UiTheme, clock: super::prompt::Clock) -> Self {
        Self {
            panel: PromptPanel::new(theme, clock),
            current: None,
            states: HashMap::new(),
            sent: false,
        }
    }

    /// Shows `question`. Answers already given to it are kept, even after another call was
    /// shown in between; highlights and notes start fresh when it is a different call.
    pub(crate) fn set_question(&mut self, question: &WaitingQuestion, state: ItemState) {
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
    pub(crate) fn forget_other_sessions(&mut self, session_id: uuid::Uuid) {
        self.states.retain(|id, _| id.session_id == session_id);
    }

    /// The agent refused the reply to question `id`. Its last answered tab (the first when none
    /// was answered, as after a refused decline) shows `error` and can be answered again; every
    /// draft is kept.
    pub(crate) fn fail(&mut self, id: &QuestionId, error: &str) {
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

    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> Option<PromptEvent> {
        match self.panel.on_key(key)? {
            PanelOutcome::Commit { key, option, note } => self.answer(key, option, &note),
            // Before the tab was drawn the key was meant for the composer, not for a question
            // nobody has seen.
            PanelOutcome::Interrupt if !self.panel.is_drawn() => {
                let source = if key.code == tuirealm::event::Key::Esc {
                    InterruptSource::Esc
                } else {
                    InterruptSource::CtrlC
                };
                Some(PromptEvent::Msg(UiMsg::Interrupt(source)))
            }
            PanelOutcome::Interrupt => self.decline(),
        }
    }

    fn answer(&mut self, index: usize, option: usize, note: &str) -> Option<PromptEvent> {
        let (id, request) = self.current.as_ref()?;
        let count = request.questions.get(index)?.options.len();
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
            return None;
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
        Some(PromptEvent::Msg(UiMsg::QuestionReply(response)))
    }

    fn decline(&mut self) -> Option<PromptEvent> {
        if self.sent {
            return None;
        }
        let (id, _) = self.current.as_ref()?;
        Some(PromptEvent::Msg(UiMsg::QuestionReply(QuestionResponse {
            id: *id,
            reply: QuestionReply::Declined {},
        })))
    }

    pub(crate) fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.panel.view(frame, area);
    }

    pub(crate) fn desired_height(&self, width: u16) -> u16 {
        self.panel.desired_height(width)
    }

    /// Whether a frame has drawn the selected tab since it took the keyboard.
    pub(crate) fn is_drawn(&self) -> bool {
        self.panel.is_drawn()
    }

    #[cfg(test)]
    pub(crate) fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
    }

    #[cfg(test)]
    pub(crate) fn without_dwell(mut self) -> Self {
        self.panel.set_dwell(std::time::Duration::ZERO);
        self
    }

    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.panel.set_theme(theme);
    }
}

/// The mounted component: the prompt on screen. It draws itself and takes its own keys, and
/// hands the Model a message for each; the Model pushes the shown question in through the
/// shared handle and reads the height and whether a frame drew it back.
pub(crate) struct QuestionMount(pub(crate) Shared<QuestionPrompt>);

impl Component for QuestionMount {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.0.borrow_mut().view(frame, area);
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

impl AppComponent<UiMsg, NoUserEvent> for QuestionMount {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        prompt_msg(key, |key| self.0.borrow_mut().on_key(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{QuestionId, QuestionResponse};
    use crate::agent::question::{
        Question, QuestionOption, QuestionReply, QuestionRequest, QuestionSelection,
    };
    use crate::ui::realm::components::prompt::test_support::{self, shows};
    use crate::ui::realm::types::UiMsg;
    use crate::ui::theme::default_theme;
    use std::collections::BTreeMap;
    use tuirealm::event::{Key, KeyEvent, KeyModifiers};

    fn waiting() -> WaitingQuestion {
        let request = QuestionRequest {
            questions: ["a", "b"]
                .into_iter()
                .map(|id| Question {
                    id: id.into(),
                    header: Some(format!("Header {id}")),
                    question: format!("Choose {id}"),
                    options: vec![
                        QuestionOption {
                            label: format!("First {id}"),
                            description: Some("the first".into()),
                        },
                        QuestionOption {
                            label: format!("Second {id}"),
                            description: None,
                        },
                    ],
                })
                .collect(),
        }
        .validated()
        .unwrap();
        WaitingQuestion {
            id: QuestionId {
                session_id: uuid::Uuid::new_v4(),
                tool_item_id: uuid::Uuid::new_v4(),
            },
            request,
        }
    }

    fn prompt_for(question: &WaitingQuestion) -> QuestionPrompt {
        let mut prompt = QuestionPrompt::new(
            default_theme(),
            crate::ui::realm::components::prompt::system_clock(),
        )
        .without_dwell();
        prompt.set_question(question, ItemState::Open);
        draw(&mut prompt, 80, 24);
        prompt
    }

    fn draw(prompt: &mut QuestionPrompt, width: u16, height: u16) -> Vec<String> {
        test_support::rows(width, height, |frame| {
            prompt.view(frame, frame.area());
        })
    }

    fn tap(prompt: &mut QuestionPrompt, code: Key) -> Option<PromptEvent> {
        prompt.on_key(&KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn type_text(prompt: &mut QuestionPrompt, text: &str) {
        for ch in text.chars() {
            tap(prompt, Key::Char(ch));
        }
    }

    fn response(question: &WaitingQuestion, reply: QuestionReply) -> Option<PromptEvent> {
        Some(PromptEvent::Msg(UiMsg::QuestionReply(QuestionResponse {
            id: question.id,
            reply,
        })))
    }

    fn answered(pairs: [(&str, QuestionSelection); 2]) -> QuestionReply {
        QuestionReply::Answered {
            answers: pairs
                .into_iter()
                .map(|(id, selection)| (id.to_owned(), selection))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    /// Answers tab "a" with its second option and a note, then tab "b" with "None of the above".
    fn answer_both(prompt: &mut QuestionPrompt) -> Option<PromptEvent> {
        tap(prompt, Key::Down);
        tap(prompt, Key::Tab);
        type_text(prompt, "because");
        tap(prompt, Key::Tab);
        assert_eq!(tap(prompt, Key::Char('2')), None);
        draw(prompt, 80, 24);
        tap(prompt, Key::Char('3'))
    }

    #[test]
    fn answering_the_last_tab_sends_one_reply_with_every_selection() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(
            answer_both(&mut prompt),
            response(
                &question,
                answered([
                    (
                        "a",
                        QuestionSelection::Option {
                            option_index: 1,
                            note: Some("because".into())
                        }
                    ),
                    ("b", QuestionSelection::None { note: None }),
                ])
            )
        );
    }

    #[test]
    fn an_answered_tab_can_be_revised_before_the_reply_goes_out() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
        draw(&mut prompt, 80, 24);

        // Back to the first tab and pick the second option instead.
        tap(&mut prompt, Key::Left);
        draw(&mut prompt, 80, 24);
        assert_eq!(tap(&mut prompt, Key::Char('2')), None);
        draw(&mut prompt, 80, 24);

        assert_eq!(
            tap(&mut prompt, Key::Enter),
            response(
                &question,
                answered([
                    (
                        "a",
                        QuestionSelection::Option {
                            option_index: 1,
                            note: None
                        }
                    ),
                    (
                        "b",
                        QuestionSelection::Option {
                            option_index: 0,
                            note: None
                        }
                    ),
                ])
            )
        );
    }

    #[test]
    fn a_tab_left_unanswered_blocks_the_reply() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
        draw(&mut prompt, 80, 24);

        // Back on the answered tab nothing is sent, and the unanswered one stays open.
        tap(&mut prompt, Key::Left);
        draw(&mut prompt, 80, 24);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
        let screen = draw(&mut prompt, 80, 24);
        assert!(shows(&screen, "□ Header b"), "{screen:#?}");
        assert!(shows(&screen, "✔ Header a"));
    }

    #[test]
    fn escape_declines_the_whole_call() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
        draw(&mut prompt, 80, 24);
        assert_eq!(
            tap(&mut prompt, Key::Esc),
            response(&question, QuestionReply::Declined {})
        );
    }

    #[test]
    fn nothing_is_sent_while_the_reply_is_in_flight() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        answer_both(&mut prompt);
        prompt.set_question(&question, ItemState::Sent);
        draw(&mut prompt, 80, 24);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
        assert_eq!(tap(&mut prompt, Key::Esc), None);
    }

    #[test]
    fn a_failure_reopens_the_prompt_with_the_error_and_keeps_the_drafts() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        let first = answer_both(&mut prompt);
        prompt.set_question(&question, ItemState::Sent);

        prompt.fail(&question.id, "could not save the answer");
        prompt.set_question(&question, ItemState::Open);
        let screen = draw(&mut prompt, 80, 24);
        assert!(shows(&screen, "could not save the answer"), "{screen:#?}");

        // The same answers go out again without being retyped.
        assert_eq!(tap(&mut prompt, Key::Enter), first);
    }

    #[test]
    fn a_different_question_starts_with_no_answers() {
        let (one, two) = (waiting(), waiting());
        let mut prompt = prompt_for(&one);
        tap(&mut prompt, Key::Enter);

        prompt.set_question(&two, ItemState::Open);
        let screen = draw(&mut prompt, 80, 24);
        assert!(!shows(&screen, "✔"), "{screen:#?}");
    }

    #[test]
    fn model_options_and_none_of_the_above_are_numbered() {
        let question = waiting();
        let screen = draw(&mut prompt_for(&question), 80, 24);
        for text in [
            "Choose a",
            "1. First a",
            "the first",
            "2. Second a",
            "3. None of the above",
        ] {
            assert!(shows(&screen, text), "{text} missing from {screen:#?}");
        }
    }

    #[test]
    fn tab_labels_are_the_header_without_a_number() {
        let question = waiting();
        let screen = draw(&mut prompt_for(&question), 80, 24);
        assert!(shows(&screen, "□ Header a"), "{screen:#?}");
        assert!(shows(&screen, "□ Header b"), "{screen:#?}");
        assert!(!shows(&screen, "1. Header"), "{screen:#?}");
        assert!(!shows(&screen, "2. Header"), "{screen:#?}");
    }

    #[test]
    fn model_text_is_sanitized() {
        let mut question = waiting();
        let request = QuestionRequest {
            questions: vec![Question {
                id: "a".into(),
                header: Some("Head\u{1b}[2Jer".into()),
                question: "Why\u{7}?".into(),
                options: vec![QuestionOption {
                    label: "Yes\u{1b}[31m".into(),
                    description: None,
                }],
            }],
        }
        .validated()
        .unwrap();
        question.request = request;
        let screen = draw(&mut prompt_for(&question), 80, 24);
        assert!(shows(&screen, "Why?"), "{screen:#?}");
        assert!(shows(&screen, "1. Yes"), "{screen:#?}");
        assert!(
            !shows(&screen, "[2J") && !shows(&screen, "[31m"),
            "{screen:#?}"
        );
    }

    #[test]
    fn an_answered_tab_marks_the_recorded_answer_apart_from_the_highlight() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(tap(&mut prompt, Key::Char('2')), None);
        draw(&mut prompt, 80, 24);

        tap(&mut prompt, Key::Left);
        draw(&mut prompt, 80, 24);
        tap(&mut prompt, Key::Up);
        let screen = draw(&mut prompt, 80, 24);

        let recorded = screen.iter().find(|row| row.contains("Second a"));
        assert!(recorded.is_some_and(|row| row.contains('✔')), "{screen:#?}");
        let highlighted = screen.iter().find(|row| row.contains("First a"));
        assert!(
            highlighted.is_some_and(|row| row.contains('❯') && !row.contains('✔')),
            "{screen:#?}"
        );
    }

    #[test]
    fn escape_before_the_question_was_drawn_is_the_composers_interrupt() {
        let question = waiting();
        let mut prompt = QuestionPrompt::new(
            default_theme(),
            crate::ui::realm::components::prompt::system_clock(),
        )
        .without_dwell();
        prompt.set_question(&question, ItemState::Open);

        assert_eq!(
            tap(&mut prompt, Key::Esc),
            Some(PromptEvent::Msg(UiMsg::Interrupt(InterruptSource::Esc)))
        );
    }

    #[test]
    fn ctrl_c_declines_like_escape() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(
            prompt.on_key(&KeyEvent {
                code: Key::Char('c'),
                modifiers: KeyModifiers::CONTROL
            }),
            response(&question, QuestionReply::Declined {})
        );
    }

    #[test]
    fn a_refused_decline_reopens_with_the_error() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert!(matches!(
            tap(&mut prompt, Key::Esc),
            Some(PromptEvent::Msg(UiMsg::QuestionReply(_)))
        ));
        prompt.fail(&question.id, "agent said no");
        let rows = draw(&mut prompt, 80, 24);
        assert!(shows(&rows, "agent said no"), "{rows:#?}");
    }

    #[test]
    fn answers_survive_switching_to_another_question_and_back() {
        let (first, second) = (waiting(), waiting());
        let mut prompt = prompt_for(&first);
        assert_eq!(tap(&mut prompt, Key::Enter), None);

        prompt.set_question(&second, ItemState::Open);
        assert!(!shows(&draw(&mut prompt, 80, 24), "✔"));
        prompt.set_question(&first, ItemState::Open);
        let rows = draw(&mut prompt, 80, 24);
        assert!(shows(&rows, "✔"), "{rows:#?}");
    }

    #[test]
    fn a_question_offered_again_repeats_the_reply_that_was_refused() {
        let (first, second) = (waiting(), waiting());
        let mut prompt = prompt_for(&first);
        tap(&mut prompt, Key::Tab);
        type_text(&mut prompt, "why");
        tap(&mut prompt, Key::Tab);
        tap(&mut prompt, Key::Char('2'));
        draw(&mut prompt, 80, 24);
        let original = tap(&mut prompt, Key::Char('3'));
        assert!(original.is_some());

        prompt.set_question(&second, ItemState::Open);
        draw(&mut prompt, 80, 24);
        prompt.fail(&first.id, "disk full");
        prompt.set_question(&first, ItemState::Open);
        draw(&mut prompt, 80, 24);
        tap(&mut prompt, Key::Right);
        let rows = draw(&mut prompt, 80, 24);
        assert!(shows(&rows, "disk full"), "{rows:#?}");

        assert_eq!(tap(&mut prompt, Key::Enter), original);
    }

    #[test]
    fn a_new_session_forgets_the_answers_of_the_sessions_before_it() {
        let (old, mut kept) = (waiting(), waiting());
        let new_session = uuid::Uuid::new_v4();
        kept.id.session_id = new_session;
        let mut prompt = prompt_for(&old);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
        prompt.set_question(&kept, ItemState::Open);
        draw(&mut prompt, 80, 24);
        assert_eq!(tap(&mut prompt, Key::Enter), None);

        prompt.forget_other_sessions(new_session);

        prompt.set_question(&old, ItemState::Open);
        let rows = draw(&mut prompt, 80, 24);
        assert!(
            !shows(&rows, "✔"),
            "the old session's answer is gone: {rows:#?}"
        );
        prompt.set_question(&kept, ItemState::Open);
        let rows = draw(&mut prompt, 80, 24);
        assert!(
            shows(&rows, "✔"),
            "the new session's answer is kept: {rows:#?}"
        );
    }
}
