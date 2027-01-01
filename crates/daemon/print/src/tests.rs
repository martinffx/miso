//! A run against a scripted Daemon: what it prints, what it sends and how it ends.

use miso_client::{ClientCall, RpcError, Update};
use miso_core::protocol::{Action, RequestId};
use miso_core::provider::types::{PauseReason, ProviderPause};
use miso_core::types::event::{LiveDelta, SessionDraft};
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, InterruptCause, LiveChange,
    PipedText, RunOutcome, Session, UserMessage, apply_decider,
};
use serde_json::json;

use crate::Ended;
use harness::{Launch, launch, start_reply};

mod harness;
mod loading;
mod reconnect;
mod stop;
mod unattended;

/// A Session in which an earlier prompt was answered with "the old answer".
fn answered() -> Session {
    let mut draft = SessionDraft::new(Session::default());
    let turn = draft
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("before")))
        .unwrap();
    draft
        .apply_decider(|s| s.mark_user_turn_ready(turn))
        .unwrap();
    draft.apply_certain_decider(|s| s.select_ready_user_turns());
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
        .unwrap();
    start_reply(&mut draft);
    let text = draft
        .session()
        .response_text_delta("the old answer")
        .unwrap();
    draft.stream(&text).unwrap();
    draft
        .apply_decider(Session::finalize_assistant_turn)
        .unwrap();
    draft.into_parts().0
}

#[test]
fn success_prints_only_the_answer_on_stdout_and_ends_stderr_with_the_resume_line() {
    let (mut daemon, running) = launch(answered(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.say("Looking.");
    daemon.call("shell", json!({"command": "ls"}));
    daemon.say("\u{1b}[1m3.14\tpi\u{1b}[0m");
    daemon.finish_reply();

    let result = running.result();
    assert_eq!(result.ended, Ended::Finished);
    assert_eq!(
        result.stdout, "\u{1b}[1m3.14\tpi\u{1b}[0m",
        "a pipe gets the answer exactly as written"
    );
    assert_eq!(
        result.stderr,
        format!("Looking.\n> shell(ls)\n{}", daemon.resume_line())
    );
}

#[test]
fn each_wait_is_one_line_on_stderr_and_stdout_holds_only_the_answer() {
    let (mut daemon, running) = launch(Session::default(), Vec::new(), Launch::default());
    let (id, _) = daemon.next_request();
    daemon.accept(id);
    daemon.submit_queued();
    let wait = |reason| {
        let retry_at = chrono::Utc::now() + chrono::TimeDelta::hours(1);
        LiveChange::ProviderPause(Some(ProviderPause { reason, retry_at }))
    };
    daemon.live(wait(PauseReason::RateLimited));
    let mut child = daemon.spawn();
    daemon.commit_in(&mut child, |draft| {
        draft.emit(wait(PauseReason::Overloaded));
    });
    daemon.commit_in(&mut child, |draft| {
        draft.emit(LiveChange::ProviderPause(None));
    });
    daemon.live(LiveChange::ProviderPause(None));
    daemon.complete(child);
    // The result goes with the call that waited.
    daemon.submit_queued();
    daemon.first_event();
    daemon.conclude("3.14");

    let result = running.result();
    assert_eq!(result.ended, Ended::Finished, "{}", result.stderr);
    assert_eq!(result.stdout, "3.14");
    let lines: Vec<&str> = result.stderr.lines().collect();
    let [root, subagent, resume] = lines.as_slice() else {
        panic!("one line for each wait: {lines:?}");
    };
    assert!(root.starts_with("rate limited · retrying in "), "{root}");
    assert!(
        subagent.starts_with("provider overloaded · retrying in "),
        "{subagent}"
    );
    assert_eq!(format!("{resume}\n"), daemon.resume_line());
}

#[test]
fn a_terminal_gets_the_answer_without_escapes_and_on_lines_of_its_own() {
    let terminal = Launch {
        stdout_is_terminal: true,
        ..Launch::default()
    };
    let (mut daemon, running) = launch(Session::default(), Vec::new(), terminal);
    daemon.take_up_prompt();
    daemon.say("\u{1b}[1ma\tb\u{1b}[0m\r\n\u{7}c");
    daemon.finish_reply();

    assert_eq!(running.result().stdout, "a\tb\nc\n");
}

#[test]
fn the_run_waits_for_subagents_before_it_prints_the_answer() {
    let (mut daemon, running) = launch(Session::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    let mut child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            daemon.session().id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "general".into(),
        ),
    );
    daemon.live(LiveChange::ChildStarted {
        session_id: child.id(),
        delegation: child.delegation().unwrap().clone(),
    });
    daemon.say("Waiting for it.");
    // The root has settled and the Subagent has not.
    daemon.finish_reply();

    let steps: [fn(&Session) -> LiveDelta; 2] = [
        |child| child.start_assistant_turn().unwrap(),
        |child| child.response_text_delta("It is quiet.").unwrap(),
    ];
    for step in steps {
        let delta = step(&child);
        child = child.stream(&delta).unwrap();
        daemon.update_of(
            &child,
            Update::Delta {
                after_seq: 0,
                delta,
            },
        );
    }
    let outcome = RunOutcome::Completed {
        response: "It is quiet.".into(),
    };
    child = {
        let mut draft = SessionDraft::new(child);
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
        draft.into_parts().0
    };
    apply_decider(&mut child, |s| s.settle_delegation(outcome.clone())).unwrap();
    daemon.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&child));
        draft.emit(LiveChange::ChildEnded {
            session_id: child.id(),
            context_breakdown: None,
            outcome,
        });
        draft.apply_certain_decider(|s| s.select_child_results());
    });
    daemon.commit(None, |draft| {
        draft.apply_certain_decider(Session::accept_child_results);
        start_reply(draft);
    });
    daemon.say("All quiet.");
    daemon.finish_reply();

    let result = running.result();
    assert_eq!(result.ended, Ended::Finished);
    assert_eq!(result.stdout, "All quiet.");
    assert_eq!(
        result.stderr,
        format!("Waiting for it.\nIt is quiet.\n{}", daemon.resume_line()),
        "text that is not the answer is not dropped"
    );
}

#[test]
fn a_turn_cut_by_a_result_does_not_end_the_prompt() {
    let completed = RunOutcome::Completed {
        response: "quiet".into(),
    };
    let cancelled = RunOutcome::Cancelled {
        incomplete_response: "quiet".into(),
    };
    for outcome in [completed, cancelled] {
        let (mut daemon, running) = launch(Session::default(), Vec::new(), Launch::default());
        daemon.take_up_prompt();
        daemon.say("Looking.");
        daemon.call("shell", json!({"command": "ls"}));
        let mut child = SessionDraft::new(Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                daemon.session().id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "look".into(),
                },
                "general".into(),
            ),
        ));
        child
            .apply_decider(|s| s.settle_delegation(outcome))
            .unwrap();
        daemon.commit(None, |draft| {
            draft.apply_certain_decider(Session::await_tool_response);
            draft.apply_certain_decider(|s| s.import_child_result(child.session()));
        });
        daemon.commit(None, |draft| {
            draft.settle_turn(InterruptCause::Steering);
        });
        daemon.first_event();
        daemon.say("All quiet.");
        daemon.finish_reply();

        let result = running.result();
        assert_eq!(result.ended, Ended::Finished, "{}", result.stderr);
        assert_eq!(result.stdout, "All quiet.");
    }
}

#[test]
fn no_answer_fails_with_a_reason_on_stderr() {
    let (mut daemon, running) = launch(answered(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.call("shell", json!({"command": "ls"}));
    daemon.finish_reply();

    let result = running.result();
    assert_eq!(result.ended, Ended::Failed);
    assert_eq!(result.stdout, "");
    assert_eq!(
        result.stderr,
        "> shell(ls)\nError: the model gave no answer\n"
    );
}

#[test]
fn a_busy_session_fails_and_no_request_is_submitted() {
    let mut queued = SessionDraft::new(answered());
    let turn = queued
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("left behind")))
        .unwrap();
    // As a model call that failed before it started leaves it.
    queued
        .apply_decider(|s| s.mark_user_turn_ready(turn))
        .unwrap();
    let mut replying = SessionDraft::new(answered());
    start_reply(&mut replying);
    for busy in [queued, replying] {
        let (mut daemon, running) = launch(busy.into_parts().0, Vec::new(), Launch::default());

        let result = running.result();
        assert_eq!(result.ended, Ended::Failed);
        assert_eq!(result.stdout, "");
        assert!(
            result.stderr.ends_with(&daemon.resume_line()),
            "{}",
            result.stderr
        );
        assert_eq!(daemon.rest(), []);
    }
}

#[test]
fn a_session_with_a_result_waiting_takes_a_prompt() {
    let session = answered();
    let mut child = SessionDraft::new(Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            session.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "general".into(),
        ),
    ));
    child
        .apply_decider(|s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "quiet".into(),
            })
        })
        .unwrap();
    let mut session = SessionDraft::new(session);
    session.apply_certain_decider(|s| s.import_child_result(child.session()));

    let (mut daemon, _running) = launch(session.into_parts().0, Vec::new(), Launch::default());

    let (_, action) = daemon.next_request();
    assert!(
        matches!(action, Action::SubmitComposer { .. }),
        "{action:?}"
    );
}

#[test]
fn a_failed_model_call_fails_with_its_reason_and_an_empty_stdout() {
    // The call is refused before it starts.
    let (mut daemon, running) = launch(answered(), Vec::new(), Launch::default());
    let (id, _) = daemon.next_request();
    daemon.accept(id);
    daemon.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
    });
    daemon.commit(None, |draft| {
        let submitting = draft.session().submitting_user_turn_ids();
        draft
            .apply_decider(|s| s.revert_submitting_user_turns_to_ready(&submitting))
            .unwrap();
    });
    daemon.report("no\u{1b}[2J credit");
    let result = running.result();
    assert_eq!(result.ended, Ended::Failed);
    assert_eq!(result.stdout, "");
    assert_eq!(result.stderr, "Error: no credit\n");

    // The stream breaks in the middle of an answer, with a reason and without one.
    for (reason, expected) in [
        (Some("the stream broke"), "Error: the stream broke\n"),
        (None, "Error: the model's response ended early\n"),
    ] {
        let (mut daemon, running) = launch(Session::default(), Vec::new(), Launch::default());
        daemon.take_up_prompt();
        daemon.say("3.1");
        daemon.commit(None, |draft| {
            draft.apply_certain_decider(|s| {
                s.interrupt_assistant_turn(InterruptCause::ProviderFailure)
            });
        });
        if let Some(reason) = reason {
            daemon.report(reason);
        }
        let result = running.result();
        assert_eq!(result.ended, Ended::Failed);
        assert_eq!(result.stdout, "");
        assert_eq!(result.stderr, expected);
    }
}

#[test]
fn piped_text_is_sent_beside_the_prompt_and_none_sends_a_composer_submission() {
    let diff = PipedText::parse("@@ -1 +1 @@\n/clear\n").unwrap();
    for piped in [Some(diff), None] {
        let (mut daemon, running) = launch(
            Session::default(),
            Vec::new(),
            Launch {
                piped: piped.clone(),
                ..Launch::default()
            },
        );
        let (id, action) = daemon.next_request();
        let sent = match action {
            Action::SubmitPiped { text, piped, .. } => (text, Some(piped)),
            Action::SubmitComposer { text, .. } => (text, None),
            other => panic!("not a submission: {other:?}"),
        };
        assert_eq!(sent, ("go".to_owned(), piped));
        daemon.refuse(id, RpcError::InvalidRequest("no".into()));

        let result = running.result();
        assert_eq!(result.ended, Ended::Failed);
        assert_eq!(result.stderr, "Error: invalid request: no\n");
    }
}

#[test]
fn an_older_daemon_that_refuses_piped_text_gives_the_restart_message() {
    let piped = Launch {
        piped: Some(PipedText::parse("a diff").unwrap()),
        ..Launch::default()
    };
    let (mut daemon, running) = launch(Session::default(), Vec::new(), piped);
    let (id, _) = daemon.next_request();
    daemon.refuse(id, RpcError::InvalidParams("unknown variant".into()));

    let result = running.result();
    assert_eq!(result.ended, Ended::Failed);
    assert_eq!(result.stdout, "");
    assert!(result.stderr.contains("/restart"), "{}", result.stderr);
    assert_eq!(daemon.rest(), [], "nothing is sent again");
}

#[test]
fn only_a_restoration_of_this_runs_own_input_is_acknowledged() {
    for theirs in [false, true] {
        let (mut daemon, running) = launch(answered(), Vec::new(), Launch::default());
        let (id, _) = daemon.next_request();
        let turn = daemon.accept(id);
        if theirs {
            daemon.commit(Some(RequestId::new_v4()), |draft| {
                draft
                    .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("theirs")))
                    .and_then(|turn| draft.apply_decider(|s| s.mark_user_turn_ready(turn)))
                    .unwrap();
            });
        }
        // Another Client cancels before the model's first Event.
        daemon.commit(Some(RequestId::new_v4()), |draft| {
            draft.apply_certain_decider(|s| s.restore_unsent_user_turns());
        });

        let result = running.result();
        assert_eq!(result.ended, Ended::Failed);
        assert_eq!(result.stdout, "");
        assert_eq!(result.stderr, "Error: the prompt was cancelled\n");
        let session_id = daemon.session().id();
        let sent = daemon.rest();
        let [ClientCall::Request(request)] = sent.as_slice() else {
            panic!("one acknowledgement: {sent:?}");
        };
        assert_eq!(
            request.action,
            Action::AcknowledgeRestoration {
                session_id,
                turn_ids: vec![turn],
            }
        );
    }
}
