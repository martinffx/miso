use super::*;
use crate::agent::protocol::Command;
use crate::agent::protocol::{QuestionId, QuestionResponse};
use crate::agent::question::{
    Question, QuestionOption, QuestionReply, QuestionRequest, QuestionSelection,
};
use crate::ui::realm::components::prompt::test_support::{self, shows};
use crate::ui::realm::interrupt::Interrupter;
use crate::ui::store::agent::prompt_head;
use crate::ui::store::test_support::LiveFixture;
use crate::ui::store::ui::{ActiveTheme, UiAction};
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

/// A prompt with no Agent behind it: tests give it questions with `set_question`.
fn bare() -> QuestionPrompt {
    let agent = Shared::new(AgentStore::detached());
    let ui = Shared::default();
    let interrupter = Interrupter::for_test(&agent, &ui);
    QuestionPrompt::new(
        agent,
        ui,
        crate::ui::realm::components::prompt::system_clock(),
        interrupter,
    )
    .without_dwell()
}

fn prompt_for(question: &WaitingQuestion) -> QuestionPrompt {
    let mut prompt = bare();
    prompt.set_question(question, ItemState::Open);
    draw(&mut prompt, 80, 24);
    prompt
}

/// The input of a question call asking what `waiting` shows.
const ASKED: &str = r#"{"questions":[
    {"id":"a","header":"Header a","question":"Choose a","options":[
        {"label":"First a","description":"the first"},{"label":"Second a"}]},
    {"id":"b","header":"Header b","question":"Choose b","options":[
        {"label":"First b","description":"the first"},{"label":"Second b"}]}]}"#;

/// A Session whose response is complete with `count` question calls asked.
fn asked(count: usize) -> Session {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    for index in 0..count {
        let id = session
            .append_provider_tool_call(
                format!("fq_{index}"),
                format!("call_q{index}"),
                "question",
                ASKED,
            )
            .unwrap();
        session.ask_provider_question(id).unwrap();
    }
    assert!(session.await_tool_response());
    session
}

/// A prompt over an Agent Store whose Session asks `count` questions, with the commands the
/// store sends. The question comes from the store, as in the running UI.
struct Asking {
    prompt: QuestionPrompt,
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    live: LiveFixture,
}

fn asking(count: usize) -> Asking {
    let mut asking = asking_undrawn(count);
    draw(&mut asking.prompt, 80, 24);
    asking
}

fn asking_undrawn(count: usize) -> Asking {
    let live = LiveFixture::new();
    let (tx, commands) = tokio::sync::mpsc::unbounded_channel();
    let agent = Shared::new(AgentStore::new(live.view.clone(), tx));
    let ui = Shared::<UiStore>::default();
    let prompt = QuestionPrompt::new(
        agent.clone(),
        ui.clone(),
        crate::ui::realm::components::prompt::system_clock(),
        Interrupter::for_test(&agent, &ui),
    )
    .without_dwell();
    let mut asking = Asking {
        prompt,
        commands,
        agent,
        ui,
        live,
    };
    asking.publish(asked(count));
    asking
}

impl Asking {
    /// The Agent publishes `session`; the store reads what waits.
    fn publish(&mut self, session: Session) {
        self.live.live.update(|root| *root = session);
        let mut agent = self.agent.borrow_mut();
        agent.pin_root();
        agent.sync_prompts();
    }

    /// The questions of the head, in call order.
    fn questions(&self) -> Vec<WaitingQuestion> {
        let head = prompt_head(self.agent.borrow().state()).unwrap();
        head.questions
            .into_iter()
            .map(|(question, _)| question)
            .collect()
    }

    /// The replies the Agent Store sent since the last call.
    fn sent(&mut self) -> Vec<QuestionResponse> {
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .map(|command| {
                let Command::QuestionResponse(response) = command else {
                    panic!("expected a reply, got {command:?}");
                };
                response
            })
            .collect()
    }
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

fn response(question: &WaitingQuestion, reply: QuestionReply) -> QuestionResponse {
    QuestionResponse {
        id: question.id,
        reply,
    }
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
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    assert_eq!(answer_both(&mut asking.prompt), None);
    assert_eq!(
        asking.sent(),
        vec![response(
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
        )]
    );
}

#[test]
fn an_answered_tab_can_be_revised_before_the_reply_goes_out() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    let prompt = &mut asking.prompt;
    assert_eq!(tap(prompt, Key::Enter), None);
    draw(prompt, 80, 24);

    // Back to the first tab and pick the second option instead.
    tap(prompt, Key::Left);
    draw(prompt, 80, 24);
    assert_eq!(tap(prompt, Key::Char('2')), None);
    draw(prompt, 80, 24);

    assert_eq!(tap(prompt, Key::Enter), None);
    assert_eq!(
        asking.sent(),
        vec![response(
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
        )]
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
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    assert_eq!(tap(&mut asking.prompt, Key::Enter), None);
    draw(&mut asking.prompt, 80, 24);
    assert_eq!(tap(&mut asking.prompt, Key::Esc), None);
    assert_eq!(
        asking.sent(),
        vec![response(&question, QuestionReply::Declined {})]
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
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    answer_both(&mut asking.prompt);
    let first = asking.sent();
    assert_eq!(first.len(), 1);

    // The Agent did not apply it: the store offers the question again with the text.
    asking
        .agent
        .borrow_mut()
        .fail_question(question.id, "could not save the answer");
    let screen = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&screen, "could not save the answer"), "{screen:#?}");

    // The same answers go out again without being retyped.
    assert_eq!(tap(&mut asking.prompt, Key::Enter), None);
    assert_eq!(asking.sent(), first);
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
    let mut asking = asking_undrawn(1);

    assert_eq!(tap(&mut asking.prompt, Key::Esc), None);

    // The question is not declined: the work waiting on it is cancelled, as the Composer would.
    let sent: Vec<Command> = std::iter::from_fn(|| asking.commands.try_recv().ok()).collect();
    assert_eq!(sent, vec![Command::Cancel]);
}

#[test]
fn ctrl_c_declines_like_escape() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    assert_eq!(
        asking.prompt.on_key(&KeyEvent {
            code: Key::Char('c'),
            modifiers: KeyModifiers::CONTROL
        }),
        None
    );
    assert_eq!(
        asking.sent(),
        vec![response(&question, QuestionReply::Declined {})]
    );
}

#[test]
fn a_refused_decline_reopens_with_the_error() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    assert_eq!(tap(&mut asking.prompt, Key::Esc), None);
    asking
        .agent
        .borrow_mut()
        .fail_question(question.id, "agent said no");
    let rows = draw(&mut asking.prompt, 80, 24);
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
    let mut asking = asking(2);
    let first = asking.questions().remove(0);
    let prompt = &mut asking.prompt;
    tap(prompt, Key::Tab);
    type_text(prompt, "why");
    tap(prompt, Key::Tab);
    tap(prompt, Key::Char('2'));
    draw(prompt, 80, 24);
    assert_eq!(tap(prompt, Key::Char('3')), None);
    let original = asking.sent();
    assert_eq!(original.len(), 1);

    // The second question is shown while the first is on its way.
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(!shows(&rows, "✔"), "{rows:#?}");
    asking
        .agent
        .borrow_mut()
        .fail_question(first.id, "disk full");
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Right);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "disk full"), "{rows:#?}");

    assert_eq!(tap(&mut asking.prompt, Key::Enter), None);
    assert_eq!(asking.sent(), original);
}

#[test]
fn forgetting_other_sessions_keeps_only_the_answers_of_the_one_given() {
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

#[test]
fn a_new_root_session_drops_the_drafts_of_the_one_before_it() {
    let mut asking = asking(1);
    let old = asked(1);
    let old_id = old.id();
    asking.publish(old.clone());
    draw(&mut asking.prompt, 80, 24);
    assert_eq!(tap(&mut asking.prompt, Key::Enter), None);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "✔ Header a"), "{rows:#?}");

    // /clear: the Model resets the prompts, then the new Session asks its own question.
    asking.agent.borrow_mut().clear_prompts();
    asking.publish(asked(1));
    draw(&mut asking.prompt, 80, 24);
    // The first Session is published again: its answer was forgotten.
    let mut back = old;
    back.set_id_for_test(old_id);
    asking.agent.borrow_mut().clear_prompts();
    asking.publish(back);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(!shows(&rows, "✔"), "{rows:#?}");
}

#[test]
fn a_republish_of_the_same_question_keeps_the_tab_and_the_drafts() {
    let mut asking = asking(1);
    let session = asked(1);
    asking.publish(session.clone());
    draw(&mut asking.prompt, 80, 24);
    assert_eq!(tap(&mut asking.prompt, Key::Enter), None);
    draw(&mut asking.prompt, 80, 24);

    asking.publish(session);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "✔ Header a"), "{rows:#?}");
    assert!(shows(&rows, "□ Header b"), "{rows:#?}");
}

#[test]
fn it_shows_the_failure_text_the_store_holds_for_its_question() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    assert_eq!(tap(&mut asking.prompt, Key::Enter), None);
    draw(&mut asking.prompt, 80, 24);

    asking
        .agent
        .borrow_mut()
        .fail_question(question.id, "the answer was refused");

    // The tab answered last shows it.
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Left);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "the answer was refused"), "{rows:#?}");
}

#[test]
fn a_reply_that_fails_again_with_the_same_text_shows_it_again() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    answer_both(&mut asking.prompt);
    asking.sent();
    asking
        .agent
        .borrow_mut()
        .fail_question(question.id, "save failed");
    draw(&mut asking.prompt, 80, 24);

    // The user answers again; the Agent refuses with the same text.
    tap(&mut asking.prompt, Key::Char('1'));
    asking
        .agent
        .borrow_mut()
        .fail_question(question.id, "save failed");
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "save failed"), "{rows:#?}");
}

#[test]
fn a_reply_that_cannot_reach_the_agent_is_offered_again_with_its_error() {
    let mut asking = asking(1);
    // The Agent's receiver is gone: the store reports the reply failed.
    drop(std::mem::replace(
        &mut asking.commands,
        tokio::sync::mpsc::unbounded_channel().1,
    ));
    assert_eq!(answer_both(&mut asking.prompt), None);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "agent command channel closed"), "{rows:#?}");
}

#[test]
fn a_decline_that_cannot_reach_the_agent_hides_the_question_and_shows_the_error_summary() {
    use crate::ui::store::turn::TurnSummary;
    let mut asking = asking(1);
    drop(std::mem::replace(
        &mut asking.commands,
        tokio::sync::mpsc::unbounded_channel().1,
    ));
    assert_eq!(tap(&mut asking.prompt, Key::Esc), None);

    let head = prompt_head(asking.agent.borrow().state());
    assert_eq!(
        crate::ui::store::screen::waiting_prompt(head.as_ref()),
        None
    );
    let summary = asking
        .ui
        .borrow()
        .select(|ui| ui.turn.turn_override.as_ref().map(|o| o.summary.clone()));
    assert_eq!(
        summary,
        Some(TurnSummary::Error("agent command channel closed".into()))
    );
}

#[test]
fn it_restyles_when_the_ui_store_theme_moves() {
    let mut asking = asking(1);
    let styled = |prompt: &mut QuestionPrompt| {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| prompt.view(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    };
    let before = styled(&mut asking.prompt);
    asking
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
    assert_ne!(before, styled(&mut asking.prompt));
}
