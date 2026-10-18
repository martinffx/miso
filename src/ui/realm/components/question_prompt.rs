//! The question prompt: one tab per question of an asked question call, drawn by the shared
//! [`PromptPanel`].
//!
//! Answers are kept here until every tab has one; then a single [`QuestionResponse`] goes out.
//! There is no review step and no way to skip a question. Esc declines the whole call.

use std::collections::BTreeMap;

use super::prompt::{PanelOutcome, PromptEvent, PromptOption, PromptPanel, PromptTab, TabState};
use crate::agent::protocol::{QuestionId, QuestionResponse};
use crate::agent::question::{QuestionReply, QuestionSelection, ValidatedQuestionRequest};
use crate::ui::realm::prompts::{ItemState, WaitingQuestion};
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::UiMsg;
use crate::ui::theme::UiTheme;
use ratatui::{Frame, layout::Rect};
use tuirealm::event::KeyEvent;

const NONE_OF_THE_ABOVE: &str = "None of the above";

pub(crate) struct QuestionPrompt {
    theme: UiTheme,
    panel: PromptPanel<usize>,
    current: Option<(QuestionId, ValidatedQuestionRequest)>,
    /// What the user answered, by question index.
    answers: BTreeMap<usize, QuestionSelection>,
    /// The tab answered last and the error the agent gave when it refused the reply.
    rejected: Option<(usize, String)>,
    last_answered: Option<usize>,
    sent: bool,
}

impl QuestionPrompt {
    pub(crate) fn new(theme: UiTheme) -> Self {
        Self {
            panel: PromptPanel::new(theme.clone()),
            theme,
            current: None,
            answers: BTreeMap::new(),
            rejected: None,
            last_answered: None,
            sent: false,
        }
    }

    /// Shows `question`. Answers already given are kept while it is the same call; a different
    /// call starts fresh.
    pub(crate) fn set_question(&mut self, question: &WaitingQuestion, state: ItemState) {
        if self.current.as_ref().map(|(id, _)| id) != Some(&question.id) {
            self.panel.clear();
            self.answers.clear();
            self.rejected = None;
            self.last_answered = None;
        }
        self.current = Some((question.id, question.request.clone()));
        self.sent = state == ItemState::Sent;
        self.refresh();
    }

    /// The agent refused the reply. The last answered tab shows `error` and can be answered
    /// again; every draft is kept.
    pub(crate) fn fail(&mut self, error: &str) {
        if let Some(last) = self.last_answered {
            self.rejected = Some((last, sanitize_terminal_text(error)));
        }
        self.sent = false;
        self.refresh();
    }

    fn refresh(&mut self) {
        let Some((_, request)) = &self.current else {
            return;
        };
        let tabs = request
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let header = question
                    .header
                    .as_deref()
                    .map_or_else(|| format!("Question {}", index + 1), sanitize_terminal_text);
                let mut options: Vec<PromptOption> = question
                    .options
                    .iter()
                    .map(|option| PromptOption {
                        label: option.label.clone(),
                        description: option.description.clone(),
                    })
                    .collect();
                options.push(PromptOption {
                    label: NONE_OF_THE_ABOVE.into(),
                    description: None,
                });
                let state = match &self.rejected {
                    _ if self.sent => TabState::Sent,
                    Some((rejected, error)) if *rejected == index => {
                        TabState::Rejected(error.clone())
                    }
                    _ if self.answers.contains_key(&index) => TabState::Answered,
                    _ => TabState::Open,
                };
                PromptTab {
                    key: index,
                    label: format!("{}. {header}", index + 1),
                    banner: None,
                    body: question.question.clone(),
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
            PanelOutcome::Interrupt => self.decline(),
            PanelOutcome::TypeThrough(ch) => Some(PromptEvent::TypeThrough(ch)),
        }
    }

    fn answer(&mut self, index: usize, option: usize, note: &str) -> Option<PromptEvent> {
        let (id, request) = self.current.as_ref()?;
        let count = request.questions.get(index)?.options.len();
        let note = Some(note.trim())
            .filter(|note| !note.is_empty())
            .map(str::to_owned);
        let selection = if option == count {
            QuestionSelection::None { note }
        } else {
            QuestionSelection::Option {
                option_index: option,
                note,
            }
        };
        self.answers.insert(index, selection);
        self.last_answered = Some(index);
        self.rejected = None;

        if self.answers.len() < request.questions.len() {
            self.refresh();
            return None;
        }
        let answers = request
            .questions
            .iter()
            .enumerate()
            .filter_map(|(index, question)| {
                Some((question.id.clone(), self.answers.get(&index)?.clone()))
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

    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.panel.set_focused(focused);
    }

    #[cfg(test)]
    pub(crate) fn set_clock(&mut self, clock: super::prompt::Clock) {
        self.panel.set_clock(clock);
    }

    #[cfg(test)]
    pub(crate) fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
    }

    #[cfg(test)]
    pub(crate) fn without_dwell(mut self) -> Self {
        self.set_dwell(std::time::Duration::ZERO);
        self
    }

    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme.clone();
        self.panel.set_theme(theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{QuestionId, QuestionResponse};
    use crate::agent::question::{
        Question, QuestionOption, QuestionReply, QuestionRequest, QuestionSelection,
    };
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
        let mut prompt = QuestionPrompt::new(default_theme()).without_dwell();
        prompt.set_question(question, ItemState::Open);
        draw(&mut prompt, 80, 24);
        prompt
    }

    fn draw(prompt: &mut QuestionPrompt, width: u16, height: u16) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
        terminal
            .draw(|frame| prompt.view(frame, frame.area()))
            .expect("TestBackend never fails");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn shows(screen: &[String], text: &str) -> bool {
        screen.iter().any(|row| row.contains(text))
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
        tap(prompt, Key::Char('2'));
        tap(prompt, Key::Tab);
        type_text(prompt, "because");
        tap(prompt, Key::Tab);
        assert_eq!(tap(prompt, Key::Enter), None);
        draw(prompt, 80, 24);
        tap(prompt, Key::Char('3'));
        tap(prompt, Key::Enter)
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
    fn the_reply_serializes_as_it_does_today() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        let Some(PromptEvent::Msg(UiMsg::QuestionReply(reply))) = answer_both(&mut prompt) else {
            panic!("expected a reply");
        };
        assert_eq!(
            serde_json::to_value(&reply.reply).unwrap(),
            serde_json::json!({
                "outcome": "answered",
                "answers": {
                    "a": {"kind": "option", "option_index": 1, "note": "because"},
                    "b": {"kind": "none"},
                }
            })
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
        tap(&mut prompt, Key::Char('2'));
        assert_eq!(tap(&mut prompt, Key::Enter), None);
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
        assert!(shows(&screen, "○ 2. Header b"), "{screen:#?}");
        assert!(shows(&screen, "✓ 1. Header a"));
    }

    #[test]
    fn escape_declines_the_whole_call() {
        let question = waiting();
        let mut prompt = prompt_for(&question);
        assert_eq!(tap(&mut prompt, Key::Enter), None);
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

        prompt.fail("could not save the answer");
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
        assert!(!shows(&screen, "✓"), "{screen:#?}");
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
        assert!(
            screen
                .iter()
                .all(|row| !row.contains('\u{1b}') && !row.contains('\u{7}'))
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
}
