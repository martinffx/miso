//! A connection to the Daemon that drops, as when it restarts.

use std::time::Duration;

use miso_client::{RpcError, ServerError, ServerMessage};
use miso_core::protocol::{Action, Outcome, Reply};
use miso_core::types::{LiveChange, RunOutcome};

use super::answered;
use super::harness::{Daemon, Launch, Running, launch};
use crate::Ended;

const MAY_STILL_RUN: &str = "may still run";

fn begin_within(within: Duration) -> (Daemon, Running) {
    let comes_back = Launch {
        comes_back: Some(within),
        ..Launch::default()
    };
    launch(answered(), Vec::new(), comes_back)
}

fn begin() -> (Daemon, Running) {
    begin_within(Duration::from_secs(10))
}

/// The run answered "done" and sent nothing after what the test read.
fn finished(mut daemon: Daemon, running: Running) {
    let result = running.result();
    assert_eq!(result.ended, Ended::Finished, "{}", result.stderr);
    assert_eq!(result.stdout, "done");
    assert_eq!(daemon.rest(), []);
}

/// The run failed; what it said.
fn failed(running: Running) -> String {
    let result = running.result();
    assert_eq!(result.ended, Ended::Failed, "{}", result.stderr);
    assert_eq!(result.stdout, "");
    result.stderr
}

#[test]
fn a_run_follows_the_reopened_session_to_its_answer_however_often_it_drops() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    for _ in 0..2 {
        daemon.drop_connection();
        daemon.come_back();
    }
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn an_answer_that_came_while_the_daemon_was_away_is_printed_once() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.drop_connection();
    daemon.conclude("done");
    daemon.come_back();
    finished(daemon, running);
}

#[test]
fn a_prompt_the_daemon_had_not_answered_is_followed_if_the_session_shows_it() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.drop_connection();
    daemon.type_in(id, "go");
    daemon.come_back();
    daemon.submit_queued();
    daemon.first_event();
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_prompt_missing_from_the_reopened_session_fails_and_is_not_sent_again() {
    for accepted in [false, true] {
        let (mut daemon, running) = begin();
        let (id, action) = daemon.next_request();
        assert!(matches!(action, Action::SubmitComposer { .. }));
        if accepted {
            // Accepted, and gone before any line of it was written.
            let line = daemon.seq() + 1;
            daemon.reply(
                id,
                Reply::Accepted {
                    seqs: line..=line,
                    outcome: Some(Outcome::UserTurn),
                },
            );
        }
        daemon.drop_connection();
        daemon.come_back();

        let resume = daemon.resume_line();
        let stderr = failed(running);
        assert!(stderr.contains("does not show the prompt"), "{stderr}");
        assert!(stderr.contains(MAY_STILL_RUN), "{stderr}");
        assert!(stderr.ends_with(&resume), "{stderr}");
        assert_eq!(daemon.rest(), [], "nothing is sent again");
    }
}

#[test]
fn a_call_that_still_waits_is_denied_again() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let call = daemon.gate("git push");
    let root = daemon.session().clone();
    daemon.next_denial(&root, call);
    // The Daemon went before it took the denial.
    daemon.drop_connection();
    daemon.come_back();
    daemon.next_denial(&root, call);
    daemon.deny(call);
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_cancel_in_flight_is_sent_again() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.say("half an answer");
    running.interrupt();
    let (cancel, action) = daemon.next_request();
    assert!(matches!(action, Action::Cancel { .. }), "{action:?}");
    daemon.drop_connection();
    daemon.come_back();

    // Under the id it had, so that a Daemon that already acted on it does not act again.
    assert_eq!(daemon.next_request(), (cancel, action));
    let from = daemon.seq();
    daemon.commit(Some(cancel), |draft| {
        draft.apply_certain_decider(|s| {
            s.interrupt_assistant_turn(miso_core::types::InterruptCause::UserStop)
        });
    });
    daemon.accept_from(cancel, from);

    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert!(!result.stderr.contains(MAY_STILL_RUN), "{}", result.stderr);
    assert_eq!(daemon.rest(), []);
}

#[test]
fn a_cancel_whose_stop_the_reopened_session_shows_is_not_sent_again() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.say("half an answer");
    running.interrupt();
    daemon.next_request();
    daemon.drop_connection();
    daemon.commit(None, |draft| {
        draft.apply_certain_decider(|s| {
            s.interrupt_assistant_turn(miso_core::types::InterruptCause::UserStop)
        });
    });
    daemon.come_back();

    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert!(!result.stderr.contains(MAY_STILL_RUN), "{}", result.stderr);
    assert_eq!(daemon.rest(), []);
}

#[test]
fn ctrl_c_ends_the_wait() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.drop_connection();
    running.goes_on();
    running.interrupt();

    let resume = daemon.resume_line();
    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert!(result.stderr.contains(MAY_STILL_RUN), "{}", result.stderr);
    assert!(result.stderr.ends_with(&resume), "{}", result.stderr);
}

#[test]
fn a_refusal_of_the_reopen_ends_the_run_at_once() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.drop_connection();
    daemon.accept_again();
    let (id, _) = daemon.next_open();
    daemon.refuse(id, RpcError::InvalidParams("unknown variant".into()));

    let stderr = failed(running);
    assert!(stderr.contains("unknown variant"), "{stderr}");
    assert!(stderr.contains(MAY_STILL_RUN), "{stderr}");
}

#[test]
fn a_daemon_that_does_not_come_back_fails_the_run() {
    let (mut daemon, running) = begin_within(Duration::from_millis(200));
    daemon.take_up_prompt();
    daemon.drop_connection();

    let resume = daemon.resume_line();
    let stderr = failed(running);
    assert!(stderr.contains("could not connect again"), "{stderr}");
    assert!(stderr.ends_with(&resume), "{stderr}");
}

#[test]
fn a_cancel_left_unanswered_over_a_takeover_does_not_follow_the_other_work() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.say("half an answer");
    running.interrupt();
    daemon.next_request();
    daemon.drop_connection();
    daemon.finish_reply();
    daemon.take_up_theirs();
    daemon.come_back();

    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert_eq!(daemon.rest(), []);
}

/// A Session the Daemon does not hold runs nothing.
#[test]
fn a_session_that_is_gone_does_not_say_that_the_prompt_may_still_run() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.drop_connection();
    daemon.accept_again();
    let (id, _) = daemon.next_open();
    let message = "session not found".into();
    daemon.refuse(id, RpcError::Server(ServerError::NotFound { message }));

    let stderr = failed(running);
    assert!(stderr.contains("could not connect again"), "{stderr}");
    assert!(!stderr.contains(MAY_STILL_RUN), "{stderr}");
}

/// Connecting again would start the Daemon the user stopped (`miso stop`).
#[test]
fn a_daemon_the_user_stopped_ends_the_run_which_does_not_connect_again() {
    for taken_up in [true, false] {
        let (mut daemon, running) = begin();
        if taken_up {
            daemon.take_up_prompt();
        } else {
            daemon.next_request();
        }
        daemon.send(&ServerMessage::DaemonStopped);
        daemon.drop_connection();

        let resume = daemon.resume_line();
        let stderr = failed(running);
        assert!(stderr.contains("the daemon was stopped"), "{stderr}");
        assert!(stderr.contains(MAY_STILL_RUN), "{stderr}");
        assert!(stderr.ends_with(&resume), "{stderr}");
        assert!(!daemon.was_connected_to_again());
    }
}

#[test]
fn a_stop_of_the_daemon_after_ctrl_c_ends_the_run_as_interrupted() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    running.interrupt();
    let (_, action) = daemon.next_request();
    assert!(matches!(action, Action::Cancel { .. }), "{action:?}");
    daemon.send(&ServerMessage::DaemonStopped);

    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert!(result.stderr.contains(MAY_STILL_RUN), "{}", result.stderr);
}

#[test]
fn a_stop_of_the_daemon_after_the_answer_does_not_fail_the_run() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.conclude("done");
    daemon.send(&ServerMessage::DaemonStopped);

    finished(daemon, running);
}

/// The user stops the Daemon that the run has just connected to again.
#[test]
fn a_daemon_stopped_while_the_run_reconnects_is_not_started_again() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.drop_connection();
    daemon.accept_again();
    daemon.next_open();
    daemon.send(&ServerMessage::DaemonStopped);

    let resume = daemon.resume_line();
    let stderr = failed(running);
    assert!(stderr.contains("the daemon was stopped"), "{stderr}");
    assert!(stderr.ends_with(&resume), "{stderr}");
    assert!(!daemon.was_connected_to_again());
}

/// The new Snapshot only lists a running Subagent, so the run asks for its Session again.
#[test]
fn a_running_subagent_listed_after_a_drop_is_asked_for() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let child = daemon.spawn();
    daemon.drop_connection();
    daemon.accept_again();
    let (id, _) = daemon.next_open();
    daemon.opened(id);
    // Checks that the Subagent's `turns` call comes, and answers it.
    daemon.serve_attach(vec![child.snapshot()]);
    daemon.live(LiveChange::ChildEnded {
        session_id: child.session.id(),
        context_breakdown: None,
        outcome: RunOutcome::Completed {
            response: "done".into(),
        },
    });
    daemon.conclude("done");
    finished(daemon, running);
}
