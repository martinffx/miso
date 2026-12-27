//! The Activity Row's working text through a whole Runtime: the Spinner Verb, the elapsed time
//! on the injected wall clock and the Turn Output the Agent streamed.

use super::*;
use chrono::Duration as ChronoDuration;
use miso_core::config::SpinnerVerbs;
use miso_core::provider::types::TokenCounts;
use miso_core::types::event::{LiveDelta, SessionEvent};
use miso_core::types::{AssistantTurn, TurnId, TurnStatus, apply_decider};
use miso_core::types::{CallCost, CallUsage, ContextFill};

/// Index 5 of the built-in list, so a run that begins here is `Fermenting…`.
fn fermenting_run() -> TurnId {
    uuid::Uuid::from_u128(5)
}

fn user_turn_with_id(id: TurnId) -> Turn {
    Turn::User(UserTurn::for_test(
        id,
        timestamp(),
        &["hi"],
        UserTurnStatus::Done,
    ))
}

fn stream(session: &mut Session, delta: LiveDelta) {
    *session = session.stream(&delta).unwrap();
}

fn assistant_started(session: &mut Session) {
    stream(
        session,
        LiveDelta::AssistantTurnStarted {
            turn_id: uuid::Uuid::new_v4(),
            started_at: timestamp(),
        },
    );
}

fn text(session: &mut Session, bytes: usize) {
    stream(
        session,
        LiveDelta::TextChunk {
            item_id: uuid::Uuid::new_v4(),
            text: "x".repeat(bytes),
        },
    );
}

fn model_at(
    seconds_into_the_run: i64,
    verbs: SpinnerVerbs,
) -> Runtime<crate::realm::terminal::RealmTerminal> {
    let wall_clock: WallClock =
        Arc::new(move || timestamp() + ChronoDuration::seconds(seconds_into_the_run));
    Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_wall_clock(wall_clock)
            .with_spinner_verbs(verbs),
    )
    .unwrap()
}

/// A model whose Agent has the user's turn `first` and streams an Assistant Turn after it.
fn model_streaming(
    seconds_into_the_run: i64,
    verbs: SpinnerVerbs,
    streamed_bytes: usize,
) -> Runtime<crate::realm::terminal::RealmTerminal> {
    let mut model = model_at(seconds_into_the_run, verbs);
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn_with_id(fermenting_run()));
    model.publish(session);
    model.update_published(|session| {
        assistant_started(session);
        text(session, streamed_bytes);
    });
    model.begin_frame();
    model
}

#[test]
fn a_streaming_turn_reads_its_verb_its_elapsed_time_and_its_streamed_tokens() {
    // 3,544 bytes of streamed text estimate to 886 tokens.
    let model = model_streaming(16, SpinnerVerbs::Default, 3_544);

    assert_eq!(activity_text(&model), "⠋ Fermenting… (16s · ↓ 886 tokens)");
}

#[test]
fn verbs_off_keeps_the_working_word_and_adds_the_elapsed_time() {
    let model = model_streaming(65, SpinnerVerbs::Off, 0);

    assert_eq!(activity_text(&model), "⠋ working... (1m 05s)");
}

#[test]
fn a_submission_after_a_finished_turn_shows_no_token_part() {
    let mut model = model_streaming(16, SpinnerVerbs::Off, 3_544);
    model.update_published(|session| {
        *session = session
            .fold(&SessionEvent::UsageRecorded {
                model: None,
                usage: CallUsage {
                    tokens: TokenCounts {
                        input: 10,
                        cached: 0,
                        output: 900,
                    },
                    cost: CallCost::Unknown,
                    context: ContextFill {
                        used: 910,
                        window: None,
                    },
                },
            })
            .unwrap();
        apply_decider(session, |s| s.finalize_assistant_turn()).unwrap();
        // The finish uses the real clock; date it inside the test's fixed time, before the
        // submission.
        let mut turns = session.turns_mut_for_test();
        turns.pop();
        turns.push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Finalized,
            timestamp() + ChronoDuration::seconds(5),
            vec![],
        )));
        turns.push(Turn::User(UserTurn::for_test(
            uuid::Uuid::new_v4(),
            timestamp() + ChronoDuration::seconds(10),
            &["again"],
            UserTurnStatus::Pending,
        )));
    });
    model.begin_frame();

    assert_eq!(activity_text(&model), "⠋ working... (6s)");
}

#[test]
fn a_wall_clock_behind_the_run_reads_no_progress() {
    let model = model_streaming(-5, SpinnerVerbs::Off, 0);

    assert_eq!(activity_text(&model), "⠋ working...");
}
