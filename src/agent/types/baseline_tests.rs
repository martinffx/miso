//! Baseline timings for the shared-state work. Ignored by default; run with
//! `cargo test baseline -- --ignored --nocapture` and compare before and
//! after the `Session` representation changes.

use super::*;
use crate::project::Project;
use crate::session_store::{SessionRecord, SessionStore};
use std::time::Instant;

const TURNS: usize = 300;
const DELTAS_PER_TURN: usize = 20;
const DELTA: &str = "The quick brown fox jumps over the lazy dog, again and again. ";
const RUNS: u32 = 50;

/// A session of `TURNS` turns: alternating user and assistant turns, ending
/// in a streaming assistant turn that has already received its deltas.
fn long_session() -> Session {
    let mut session = Session::default();
    for index in 0..TURNS / 2 {
        session
            .create_pending_user_turn(UserMessage::new(format!("question {index}")))
            .unwrap();
        let ready = session.pending_user_turn_id().unwrap();
        session.mark_user_turn_ready(ready).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
        session.start_assistant_turn().unwrap();
        for _ in 0..DELTAS_PER_TURN {
            session.append_response_text(DELTA);
        }
        if index + 1 < TURNS / 2 {
            session.finalize_assistant_turn().unwrap();
        }
    }
    assert_eq!(session.turns().len(), TURNS);
    session
}

fn average(mut run: impl FnMut()) -> std::time::Duration {
    run(); // untimed warm-up
    let start = Instant::now();
    for _ in 0..RUNS {
        run();
    }
    start.elapsed() / RUNS
}

#[test]
#[ignore = "benchmark: run with --ignored --nocapture"]
fn baseline_clone_append_and_write_on_a_300_turn_session() {
    let session = long_session();

    let clone = average(|| {
        std::hint::black_box(session.clone());
    });
    let clone_and_append = average(|| {
        let mut copy = session.clone();
        copy.append_response_text(DELTA);
        std::hint::black_box(copy);
    });

    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let now = Utc::now();
    let record = SessionRecord::new(
        crate::session_store::test_origin(),
        None,
        now,
        now,
        session.durable_snapshot(),
    );
    let write = average(|| store.write(&record).unwrap());

    // One long reply (5000 deltas, ~300 KB) in a one-turn Session: the append
    // delta in isolation, without the cost of cloning 300 turns.
    let mut long_reply = Session::default();
    long_reply.start_assistant_turn().unwrap();
    for _ in 0..5000 {
        long_reply.append_response_text(DELTA);
    }
    let long_clone_and_append = average(|| {
        let mut copy = long_reply.clone();
        copy.append_response_text(DELTA);
        std::hint::black_box(copy);
    });

    // The same reply held as a plain String, which is what Text replaced.
    let string_reply = DELTA.repeat(5000);
    let string_clone_and_append = average(|| {
        let mut copy = string_reply.clone();
        copy.push_str(DELTA);
        std::hint::black_box(copy);
    });

    println!("baseline ({TURNS} turns, average of {RUNS} runs)");
    println!("  session clone:             {clone:?}");
    println!("  clone + one text delta:    {clone_and_append:?}");
    println!("  clone + delta, 300 KB reply: {long_clone_and_append:?}");
    println!("  same, as a String:           {string_clone_and_append:?}");
    println!("  SessionStore::write:       {write:?} (durable snapshot, 299 turns)");
}
