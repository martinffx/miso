//! Baseline timings for the shared-state work. Ignored by default; run with
//! `cargo test baseline -- --ignored --nocapture` and compare before and
//! after the `Session` representation changes.

use crate::session_store::{SessionStore, StoredSession};
use chrono::Utc;
use miso_core::project::Project;
use miso_core::types::{
    Session, UserMessage, apply_certain_decider, apply_decider, apply_response_text,
    apply_start_assistant_turn,
};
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
        apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new(format!("question {index}")))
        })
        .unwrap();
        let ready = session.pending_user_turn_id().unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(ready)).unwrap();
        let selected = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
        apply_decider(&mut session, |s| {
            s.mark_submitting_user_turns_done(&selected)
        })
        .unwrap();
        apply_start_assistant_turn(&mut session).unwrap();
        for _ in 0..DELTAS_PER_TURN {
            apply_response_text(&mut session, DELTA).unwrap();
        }
        if index + 1 < TURNS / 2 {
            apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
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
        apply_response_text(&mut copy, DELTA).unwrap();
        std::hint::black_box(copy);
    });

    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let now = Utc::now();
    // The log equivalent of a record write: the `Created` line of a first commit, holding the
    // whole durable snapshot, written and synced to a new log.
    let snapshot = session.durable_snapshot();
    let write = average(|| {
        let mut fresh = snapshot.clone();
        fresh.set_id_for_test(uuid::Uuid::new_v4());
        let record = StoredSession::new(crate::session_store::test_origin(), None, now, now, fresh);
        crate::session_store::seed_record(&store, &record);
    });

    // One long reply (5000 deltas, ~300 KB) in a one-turn Session: the append
    // delta in isolation, without the cost of cloning 300 turns.
    let mut long_reply = Session::default();
    apply_start_assistant_turn(&mut long_reply).unwrap();
    for _ in 0..5000 {
        apply_response_text(&mut long_reply, DELTA).unwrap();
    }
    let long_clone_and_append = average(|| {
        let mut copy = long_reply.clone();
        apply_response_text(&mut copy, DELTA).unwrap();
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
    println!("  first-commit Created line: {write:?} (durable snapshot, 299 turns)");
}
