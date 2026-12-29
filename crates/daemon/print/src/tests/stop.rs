//! Ctrl-C, another Client's Cancel, falling behind, a lost Daemon and a closed stdout.

use std::io::ErrorKind;

use miso_client::RpcError;
use miso_core::protocol::{Action, Outcome, Rejection, Reply, RequestId};
use miso_core::tool::{ToolError, ToolResult};
use miso_core::types::{InterruptCause, Session, TurnId};

use super::answered;
use super::harness::{Daemon, Launch, Running, gate, launch, settle, start_reply};
use crate::Ended;

const MAY_STILL_RUN: &str = "may still run";

fn begin() -> (Daemon, Running) {
    launch(answered(), Vec::new(), Launch::default())
}

/// The run was interrupted, sent nothing after what the test read, and warned that the prompt may
/// still run only if `warned`.
fn interrupted(mut daemon: Daemon, running: Running, warned: bool) {
    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert_eq!(result.stdout, "");
    let stderr = result.stderr;
    assert_eq!(stderr.contains(MAY_STILL_RUN), warned, "{stderr}");
    assert_eq!(stderr.contains("do not send it again"), warned, "{stderr}");
    assert_eq!(stderr.ends_with(&daemon.resume_line()), warned, "{stderr}");
    assert_eq!(daemon.rest(), []);
}

fn failed(mut daemon: Daemon, running: Running) -> String {
    let result = running.result();
    assert_eq!(result.ended, Ended::Failed, "{}", result.stderr);
    assert_eq!(result.stdout, "");
    assert_eq!(daemon.rest(), []);
    result.stderr
}

fn finished(mut daemon: Daemon, running: Running) {
    let result = running.result();
    assert_eq!(result.ended, Ended::Finished, "{}", result.stderr);
    assert_eq!(result.stdout, "done");
    assert_eq!(daemon.rest(), []);
}

impl Daemon {
    /// The Client's next request, which must be a Cancel, as its id and the turn it names.
    fn next_cancel(&mut self) -> (RequestId, TurnId) {
        match self.next_request() {
            (id, Action::Cancel { turn_id }) => (id, turn_id),
            (_, other) => panic!("not a Cancel: {other:?}"),
        }
    }

    fn latest_turn(&self) -> TurnId {
        self.session().turns().last().unwrap().id()
    }

    /// Cancel `id` interrupts the open Assistant Turn.
    fn stop_reply(&mut self, id: RequestId) {
        self.commit(Some(id), |draft| {
            draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::UserStop));
        });
    }

    fn move_turn(&mut self, id: RequestId) {
        let reason = Rejection::TurnMoved;
        self.reply(id, Reply::Rejected { reason });
    }

    /// The run has taken in all that was sent: it falls behind and follows a fresh Snapshot.
    fn catch_up(&mut self) {
        self.lag();
        self.serve_attach(Vec::new());
    }
}

#[test]
fn ctrl_c_before_the_prompt_is_submitted_sends_nothing() {
    let mut busy = miso_core::types::event::SessionDraft::new(answered());
    start_reply(&mut busy);
    for session in [answered(), busy.into_parts().0] {
        let early = Launch {
            interrupted_before: true,
            ..Launch::default()
        };
        let (daemon, running) = launch(session, Vec::new(), early);
        interrupted(daemon, running, false);
    }
}

#[test]
fn ctrl_c_while_only_this_runs_user_turn_waits_withdraws_it() {
    for submitting in [false, true] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        let turn = daemon.accept(id);
        if submitting {
            daemon.submit_queued();
        }
        daemon.catch_up();
        running.interrupt();
        let (cancel, named) = daemon.next_cancel();
        assert_eq!(named, turn);
        let from = daemon.seq();
        daemon.commit(Some(cancel), |draft| {
            draft.apply_certain_decider(Session::restore_unsent_user_turns);
        });
        // Only this run's input came back, so it is acknowledged.
        let (_, action) = daemon.next_request();
        assert!(matches!(action, Action::AcknowledgeRestoration { .. }));
        daemon.accept_from(cancel, from);
        interrupted(daemon, running, false);
    }
}

/// Another Client's turn starts before the Cancel arrives, so this is also the run whose Cancel
/// stops their turn and leaves this run's User Turn queued.
#[test]
fn a_takeover_while_the_cancel_is_in_flight_is_still_an_interrupted_run() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.type_in(RequestId::new_v4(), "theirs");
    daemon.submit_queued();
    daemon.accept(id);
    daemon.catch_up();
    running.interrupt();
    let (cancel, _) = daemon.next_cancel();
    daemon.first_event();
    daemon.catch_up();
    running.goes_on();
    let from = daemon.seq();
    daemon.stop_reply(cancel);
    daemon.accept_from(cancel, from);
    interrupted(daemon, running, true);
}

#[test]
fn a_takeover_after_take_up_ends_an_interrupted_run_and_is_not_cancelled_again() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.type_in(RequestId::new_v4(), "theirs");
    daemon.catch_up();
    running.interrupt();
    let (cancel, _) = daemon.next_cancel();
    daemon.finish_reply();
    daemon.submit_queued();
    daemon.first_event();
    daemon.move_turn(cancel);
    interrupted(daemon, running, false);
}

#[test]
fn ctrl_c_while_another_clients_shell_call_runs_ahead_leaves_the_prompt_queued() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    let mut shell = None;
    daemon.commit(Some(RequestId::new_v4()), |draft| {
        shell = Some(draft.apply_certain_decider(|s| s.begin_user_shell_call("sleep 9")));
    });
    let (shell, _) = shell.unwrap();
    daemon.accept(id);
    daemon.catch_up();
    running.interrupt();
    let (cancel, _) = daemon.next_cancel();
    let from = daemon.seq();
    daemon.commit(Some(cancel), |draft| {
        let stopped = ToolResult::from_execution(Err(ToolError::cancelled()), true);
        draft
            .apply_decider(|s| s.settle_user_shell_call(shell, stopped))
            .unwrap();
    });
    daemon.accept_from(cancel, from);
    interrupted(daemon, running, true);
}

#[test]
fn a_refused_cancel_with_the_prompt_still_queued_ends_the_run() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.accept(id);
    daemon.catch_up();
    running.interrupt();
    let (cancel, _) = daemon.next_cancel();
    daemon.move_turn(cancel);
    interrupted(daemon, running, true);
}

#[test]
fn a_refused_cancel_is_sent_again_for_the_turn_this_run_has_moved_to() {
    for queued in [true, false] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        daemon.accept(id);
        if !queued {
            daemon.submit_queued();
            daemon.first_event();
        }
        daemon.catch_up();
        running.interrupt();
        let (refused, first) = daemon.next_cancel();
        if queued {
            daemon.submit_queued();
            daemon.first_event();
        } else {
            let child = daemon.spawn();
            daemon.finish_reply();
            daemon.complete(child);
            daemon.submit_queued();
            daemon.first_event();
        }
        daemon.move_turn(refused);
        let (cancel, named) = daemon.next_cancel();
        assert_ne!(named, first);
        assert_eq!(named, daemon.latest_turn());
        let from = daemon.seq();
        daemon.stop_reply(cancel);
        daemon.accept_from(cancel, from);
        interrupted(daemon, running, false);
    }
}

#[test]
fn ctrl_c_after_a_takeover_sends_no_cancel() {
    for refused in [false, true] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        daemon.take_up_theirs();
        daemon.catch_up();
        running.interrupt();
        running.goes_on();
        if refused {
            daemon.refuse(id, RpcError::InvalidRequest("too long".into()));
        } else {
            daemon.accept(id);
        }
        interrupted(daemon, running, !refused);
    }
}

#[test]
fn ctrl_c_during_a_turn_waits_for_the_cancel_to_settle() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.say("half an answer");
    daemon.catch_up();
    running.interrupt();
    let (cancel, named) = daemon.next_cancel();
    assert_eq!(named, daemon.latest_turn());
    // The answer comes before the line it speaks of.
    let next = daemon.seq() + 1;
    daemon.accept_lines(cancel, next..=next);
    running.goes_on();
    daemon.stop_reply(cancel);
    interrupted(daemon, running, false);
}

#[test]
fn an_answer_that_comes_before_the_cancel_arrives_is_not_printed() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.catch_up();
    running.interrupt();
    daemon.next_cancel();
    daemon.conclude("done");
    interrupted(daemon, running, false);
}

#[test]
fn a_second_ctrl_c_returns_at_once() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.catch_up();
    running.interrupt();
    daemon.next_cancel();
    running.interrupt();
    // Nobody answered the Cancel, so it may not have stopped the prompt.
    interrupted(daemon, running, true);
}

#[test]
fn a_cancel_by_another_client_is_a_failure() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.say("half an answer");
    daemon.stop_reply(RequestId::new_v4());
    assert_eq!(failed(daemon, running), "Error: the prompt was cancelled\n");
}

#[test]
fn a_lag_attaches_again_and_the_run_still_finishes() {
    for told in [false, true] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        daemon.accept(id);
        daemon.submit_queued();
        if told {
            daemon.lag();
            daemon.first_event();
            daemon.conclude("done");
        } else {
            // The start of the reply is missed: its text does not fold, and the rest is dropped.
            daemon.miss(Daemon::first_event);
            daemon.conclude("done");
        }
        daemon.serve_attach(Vec::new());
        finished(daemon, running);
    }
}

#[test]
fn a_model_call_that_fails_to_start_during_a_lag_ends_the_run() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.accept(id);
    daemon.submit_queued();
    daemon.lag();
    daemon.commit(None, |draft| {
        draft
            .apply_decider(Session::revert_all_submitting_user_turns_to_ready)
            .unwrap();
    });
    daemon.serve_attach(Vec::new());
    assert!(failed(daemon, running).contains("the model call failed before it started"));
}

#[test]
fn a_prompt_taken_up_and_answered_during_a_lag_finishes_the_run() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.lag();
    daemon.accept(id);
    daemon.submit_queued();
    daemon.first_event();
    daemon.conclude("done");
    daemon.serve_attach(Vec::new());
    finished(daemon, running);
}

#[test]
fn a_refused_attach_fails_the_run() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.lag();
    let id = daemon.next_attach();
    daemon.refuse(id, RpcError::InvalidRequest("gone".into()));
    assert!(failed(daemon, running).contains("gone"));
}

#[test]
fn a_fresh_snapshot_with_an_open_turn_while_the_prompt_is_queued_is_a_takeover() {
    for theirs in ["theirs", "go"] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        daemon.lag();
        daemon.type_in(RequestId::new_v4(), theirs);
        daemon.submit_queued();
        let line = daemon.seq() + 1;
        daemon.type_in(id, "go");
        daemon.first_event();
        daemon.gate("git push");
        daemon.serve_attach(Vec::new());
        running.goes_on();
        daemon.reply(
            id,
            Reply::Accepted {
                seqs: line..=line,
                outcome: Some(Outcome::UserTurn),
            },
        );

        let resume = daemon.resume_line();
        let stderr = failed(daemon, running);
        assert!(stderr.contains(MAY_STILL_RUN), "{stderr}");
        assert!(stderr.ends_with(&resume), "{stderr}");
    }
}

#[test]
fn a_fresh_snapshot_that_leaves_unclear_who_started_the_turn_is_a_takeover() {
    for still_open in [true, false] {
        let (mut daemon, running) = begin();
        daemon.take_up_prompt();
        let child = daemon.spawn();
        daemon.lag();
        daemon.type_in(RequestId::new_v4(), "theirs");
        daemon.finish_reply();
        daemon.submit_queued();
        daemon.first_event();
        daemon.finish_reply();
        daemon.complete(child);
        daemon.submit_queued();
        daemon.first_event();
        if still_open {
            daemon.gate("git push");
        } else {
            daemon.conclude("perhaps theirs");
        }
        daemon.serve_attach(Vec::new());

        let resume = daemon.resume_line();
        let stderr = failed(daemon, running);
        assert!(!stderr.contains(MAY_STILL_RUN), "it ran: {stderr}");
        assert!(stderr.ends_with(&resume), "{stderr}");
    }
}

#[test]
fn an_accepted_user_turn_missing_from_a_fresh_snapshot_fails_the_run() {
    for seen in [false, true] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        if seen {
            daemon.accept(id);
            daemon.lag();
        } else {
            daemon.lag();
            daemon.accept(id);
        }
        // Another Client cancels it, and its TUI takes the text back.
        daemon.commit(Some(RequestId::new_v4()), |draft| {
            let restored = draft.apply_certain_decider(Session::restore_unsent_user_turns);
            let ids: Vec<TurnId> = restored.iter().map(|turn| turn.turn_id).collect();
            draft.apply_certain_decider(|s| s.acknowledge_restorations(&ids));
        });
        daemon.serve_attach(Vec::new());
        failed(daemon, running);
    }
}

#[test]
fn a_subagent_the_prompt_started_during_a_lag_is_this_runs_and_an_older_one_is_not() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    let mut older = daemon.spawn();
    daemon.commit_in(&mut older, |draft| {
        start_reply(draft);
        gate(draft, "git push");
    });
    daemon.lag();
    daemon.accept(id);
    daemon.submit_queued();
    daemon.first_event();
    let mut child = daemon.spawn();
    let mut call = None;
    daemon.commit_in(&mut child, |draft| {
        start_reply(draft);
        call = Some(gate(draft, "git fetch"));
    });
    let call = call.unwrap();
    daemon.serve_attach(vec![older.snapshot(), child.snapshot()]);

    daemon.next_denial(&child.session, call);
    // The root has settled, and the run waits for the Subagent it started.
    daemon.conclude("waiting");
    running.goes_on();
    daemon.commit_in(&mut child, |draft| {
        settle(draft, call, Err(ToolError::denied("denied by user")));
        draft.apply_certain_decider(Session::resume_assistant_continuation);
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    daemon.complete(child);
    daemon.submit_queued();
    daemon.first_event();
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_lost_daemon_fails_and_nothing_is_sent_again() {
    for stopping in [false, true] {
        let (mut daemon, running) = begin();
        daemon.take_up_prompt();
        if stopping {
            daemon.catch_up();
            running.interrupt();
            daemon.next_cancel();
        }
        daemon.hang_up();
        if stopping {
            interrupted(daemon, running, true);
        } else {
            let stderr = failed(daemon, running);
            assert!(stderr.contains("lost the connection"), "{stderr}");
        }
    }
}

#[test]
fn a_closed_stdout_ends_quietly_and_any_other_write_error_fails() {
    for (error, ended) in [
        (ErrorKind::BrokenPipe, Ended::Finished),
        (ErrorKind::StorageFull, Ended::Failed),
    ] {
        let unwritable = Launch {
            stdout_error: Some(error),
            ..Launch::default()
        };
        let (mut daemon, running) = launch(answered(), Vec::new(), unwritable);
        daemon.take_up_prompt();
        daemon.conclude("done");
        let result = running.result();
        assert_eq!(result.ended, ended, "{}", result.stderr);
        assert_eq!(
            result.stderr == daemon.resume_line(),
            ended == Ended::Finished,
            "{}",
            result.stderr
        );
    }
}
