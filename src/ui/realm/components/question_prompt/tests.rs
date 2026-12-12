use super::*;
use crate::agent::protocol::Action;
use crate::agent::protocol::QuestionResponse;
use crate::agent::question::{QuestionReply, QuestionSelection};
use crate::agent::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};
use crate::ui::realm::components::prompt::test_support::{self, shows};
use crate::ui::realm::interrupt::Interrupter;
use crate::ui::store::agent::prompt_head;
use crate::ui::store::test_support::LiveFixture;
use crate::ui::store::ui::{ActiveTheme, UiAction};
use std::collections::BTreeMap;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

/// The input of a question call asking what `waiting` shows.
const ASKED: &str = r#"{"questions":[
    {"id":"a","header":"Header a","question":"Choose a","options":[
        {"label":"First a","description":"the first"},{"label":"Second a"}]},
    {"id":"b","header":"Header b","question":"Choose b","options":[
        {"label":"First b","description":"the first"},{"label":"Second b"}]}]}"#;

/// A Session whose response is complete with `count` question calls asked.
fn asked(count: usize) -> Session {
    asked_with(ASKED, count)
}

/// As `asked`, with the question calls carrying `input`.
fn asked_with(input: &str, count: usize) -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    for index in 0..count {
        let id = apply_decider(&mut session, |s| {
            s.append_provider_tool_call(
                format!("fq_{index}"),
                format!("call_q{index}"),
                "question",
                input,
            )
        })
        .unwrap();
        apply_decider(&mut session, |s| s.ask_provider_question(id)).unwrap();
    }
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    session
}

/// A prompt over an Agent Store whose Session asks `count` questions, with the commands the
/// store sends. The question comes from the store, as in the running UI.
struct Asking {
    prompt: QuestionPrompt,
    commands: crate::ui::store::test_support::ActionReceiver,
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
    asking_over(asked(count))
}

/// As `asking_undrawn`, over `session`.
fn asking_over(session: Session) -> Asking {
    asking_with(session, std::sync::Arc::default())
}

/// As `asking_over`, with `keymap` in the UI Store before the prompt is built.
fn asking_with(session: Session, keymap: std::sync::Arc<crate::keymap::Keymap>) -> Asking {
    let live = LiveFixture::new();
    let commands = live.receiver();
    let agent = Shared::new(live.store());
    let ui = Shared::<UiStore>::default();
    ui.borrow_mut().dispatch(UiAction::Keymap(keymap));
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
    asking.publish(session);
    asking
}

impl Asking {
    /// The Agent publishes `session`; the store reads what waits.
    fn publish(&mut self, session: Session) {
        if session.id() == self.live.live.session().id() {
            self.live.edit(|root| *root = session);
        } else {
            // Another root: the Client is seated on it, as `/clear` does.
            self.live.seat_on(&session);
        }
        let mut agent = self.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
        agent.observe_prompts();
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
                let Action::QuestionResponse(response) = command else {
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

fn tap(prompt: &mut QuestionPrompt, code: Key) {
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
fn answer_both(prompt: &mut QuestionPrompt) {
    tap(prompt, Key::Down);
    tap(prompt, Key::Tab);
    type_text(prompt, "because");
    tap(prompt, Key::Tab);
    tap(prompt, Key::Char('2'));
    draw(prompt, 80, 24);
    tap(prompt, Key::Char('3'))
}

#[test]
fn answering_the_last_tab_sends_one_reply_with_every_selection() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    answer_both(&mut asking.prompt);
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
fn the_note_applies_an_edit_rebound_in_the_keymap() {
    let keymap = test_support::keymap_binding("editor.line.start", "ctrl+o");
    let mut asking = asking_with(asked(1), keymap);
    draw(&mut asking.prompt, 80, 24);
    let question = asking.questions().remove(0);
    tap(&mut asking.prompt, Key::Down);
    tap(&mut asking.prompt, Key::Tab);
    type_text(&mut asking.prompt, "abc");
    asking.prompt.on_key(&KeyEvent {
        code: Key::Char('o'),
        modifiers: KeyModifiers::CONTROL,
    });
    type_text(&mut asking.prompt, "X");
    tap(&mut asking.prompt, Key::Tab);
    tap(&mut asking.prompt, Key::Char('2'));
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Char('3'));
    assert_eq!(
        asking.sent(),
        vec![response(
            &question,
            answered([
                (
                    "a",
                    QuestionSelection::Option {
                        option_index: 1,
                        note: Some("Xabc".into())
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
    tap(prompt, Key::Enter);
    draw(prompt, 80, 24);

    // Back to the first tab and pick the second option instead.
    tap(prompt, Key::Left);
    draw(prompt, 80, 24);
    tap(prompt, Key::Char('2'));
    draw(prompt, 80, 24);

    tap(prompt, Key::Enter);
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
    let mut asking = asking(1);
    let prompt = &mut asking.prompt;
    tap(prompt, Key::Enter);
    draw(prompt, 80, 24);

    // Back on the answered tab nothing is sent, and the unanswered one stays open.
    tap(prompt, Key::Left);
    draw(prompt, 80, 24);
    tap(prompt, Key::Enter);
    let screen = draw(prompt, 80, 24);
    assert!(shows(&screen, "□ Header b"), "{screen:#?}");
    assert!(shows(&screen, "✔ Header a"));
    assert_eq!(asking.sent(), vec![]);
}

#[test]
fn escape_declines_the_whole_call() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    tap(&mut asking.prompt, Key::Enter);
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Esc);
    assert_eq!(
        asking.sent(),
        vec![response(&question, QuestionReply::Declined {})]
    );
}

#[test]
fn nothing_is_sent_while_the_reply_is_in_flight() {
    let mut asking = asking(1);
    answer_both(&mut asking.prompt);
    assert_eq!(asking.sent().len(), 1);
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Enter);
    tap(&mut asking.prompt, Key::Esc);
    assert_eq!(asking.sent(), vec![]);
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
    tap(&mut asking.prompt, Key::Enter);
    assert_eq!(asking.sent(), first);
}

#[test]
fn a_different_question_starts_with_no_answers() {
    let mut asking = asking(2);
    answer_both(&mut asking.prompt);
    assert_eq!(asking.sent().len(), 1);

    // The second question is shown while the first is on its way.
    let screen = draw(&mut asking.prompt, 80, 24);
    assert!(!shows(&screen, "✔"), "{screen:#?}");
}

#[test]
fn model_options_and_none_of_the_above_are_numbered() {
    let screen = draw(&mut asking(1).prompt, 80, 24);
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
    let screen = draw(&mut asking(1).prompt, 80, 24);
    assert!(shows(&screen, "□ Header a"), "{screen:#?}");
    assert!(shows(&screen, "□ Header b"), "{screen:#?}");
    assert!(!shows(&screen, "1. Header"), "{screen:#?}");
    assert!(!shows(&screen, "2. Header"), "{screen:#?}");
}

#[test]
fn model_text_is_sanitized() {
    let input = serde_json::json!({"questions": [{
        "id": "a",
        "header": "Head\u{1b}[2Jer",
        "question": "Why\u{7}?",
        "options": [{"label": "Yes\u{1b}[31m"}],
    }]})
    .to_string();
    let mut asking = asking_over(asked_with(&input, 1));
    draw(&mut asking.prompt, 80, 24);
    let screen = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&screen, "Why?"), "{screen:#?}");
    assert!(shows(&screen, "1. Yes"), "{screen:#?}");
    assert!(
        !shows(&screen, "[2J") && !shows(&screen, "[31m"),
        "{screen:#?}"
    );
}

#[test]
fn an_answered_tab_marks_the_recorded_answer_apart_from_the_highlight() {
    let mut asking = asking(1);
    let prompt = &mut asking.prompt;
    tap(prompt, Key::Char('2'));
    draw(prompt, 80, 24);

    tap(prompt, Key::Left);
    draw(prompt, 80, 24);
    tap(prompt, Key::Up);
    let screen = draw(prompt, 80, 24);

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

    tap(&mut asking.prompt, Key::Esc);

    // The question is not declined: the work waiting on it is cancelled, as the Composer would.
    let root = asking.agent.borrow().root().unwrap().id();
    let sent: Vec<_> = std::iter::from_fn(|| asking.commands.try_recv_to().ok()).collect();
    assert_eq!(
        sent,
        vec![(
            root,
            crate::ui::store::test_support::cancel_of(asking.agent.borrow().root().unwrap())
        )]
    );
}

#[test]
fn ctrl_c_declines_like_escape() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    asking.prompt.on_key(&KeyEvent {
        code: Key::Char('c'),
        modifiers: KeyModifiers::CONTROL,
    });
    assert_eq!(
        asking.sent(),
        vec![response(&question, QuestionReply::Declined {})]
    );
}

#[test]
fn a_refused_decline_reopens_with_the_error() {
    let mut asking = asking(1);
    let question = asking.questions().remove(0);
    tap(&mut asking.prompt, Key::Esc);
    asking
        .agent
        .borrow_mut()
        .fail_question(question.id, "agent said no");
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "agent said no"), "{rows:#?}");
}

#[test]
fn answers_survive_switching_to_another_question_and_back() {
    let mut asking = asking(2);
    let first = asking.questions().remove(0);
    answer_both(&mut asking.prompt);
    assert_eq!(asking.sent().len(), 1);

    // The second question is shown while the first is on its way.
    assert!(!shows(&draw(&mut asking.prompt, 80, 24), "✔"));
    asking.agent.borrow_mut().fail_question(first.id, "refused");
    let rows = draw(&mut asking.prompt, 80, 24);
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
    tap(prompt, Key::Char('3'));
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

    tap(&mut asking.prompt, Key::Enter);
    assert_eq!(asking.sent(), original);
}

#[test]
fn a_new_root_session_drops_the_drafts_of_the_one_before_it() {
    let mut asking = asking(1);
    let old = asked(1);
    let old_id = old.id();
    asking.publish(old.clone());
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Enter);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "✔ Header a"), "{rows:#?}");

    // /clear: the Runtime resets the prompts, then the new Session asks its own question.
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
fn a_new_root_session_keeps_the_answers_given_to_its_own_questions() {
    // The store cannot answer a question of a session before it is the root, so the kept
    // question is shown directly under the id the next root will have.
    let mut asking = asking(1);
    let old = asking.questions().remove(0);
    tap(&mut asking.prompt, Key::Enter);
    let mut kept = old.clone();
    let new_session = uuid::Uuid::new_v4();
    kept.id.session_id = new_session;
    asking.prompt.set_question(&kept, ItemState::Open);
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Enter);

    asking.prompt.forget_other_sessions(new_session);

    asking.prompt.set_question(&old, ItemState::Open);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(
        !shows(&rows, "✔"),
        "the old session's answer is gone: {rows:#?}"
    );
    asking.prompt.set_question(&kept, ItemState::Open);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(
        shows(&rows, "✔"),
        "the new session's answer is kept: {rows:#?}"
    );
}

#[test]
fn a_republish_of_the_same_question_keeps_the_tab_and_the_drafts() {
    let mut asking = asking(1);
    let session = asked(1);
    asking.publish(session.clone());
    draw(&mut asking.prompt, 80, 24);
    tap(&mut asking.prompt, Key::Enter);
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
    tap(&mut asking.prompt, Key::Enter);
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
    // The connection to the Agent is gone: the store reports the reply failed.
    crate::ui::store::test_support::disconnect(&asking.live.wire, &mut asking.agent.borrow_mut());
    answer_both(&mut asking.prompt);
    let rows = draw(&mut asking.prompt, 80, 24);
    assert!(shows(&rows, "agent command channel closed"), "{rows:#?}");
}

#[test]
fn a_decline_that_cannot_reach_the_agent_hides_the_question_and_shows_the_error_summary() {
    use crate::ui::store::turn::TurnSummary;
    let mut asking = asking(1);
    crate::ui::store::test_support::disconnect(&asking.live.wire, &mut asking.agent.borrow_mut());
    tap(&mut asking.prompt, Key::Esc);

    assert_eq!(
        crate::ui::store::agent::waiting_kind(asking.agent.borrow().state()),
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
