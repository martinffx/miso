//! The Subagents a run loads after it attaches again: the running ones, which it waits for.

use miso_client::{ClientCall, RpcError, ServerError};
use miso_core::protocol::Action;
use miso_core::types::event::SessionDraft;
use miso_core::types::{InterruptCause, LiveChange, RunOutcome, Session, UserMessage};
use serde_json::json;

use super::harness::{Child, Daemon, Launch, launch, start_reply};
use crate::Ended;

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

/// A Subagent that has called `command`, which ran.
fn working(daemon: &mut Daemon, command: &str) -> Child {
    let mut child = daemon.spawn();
    daemon.commit_in(&mut child, |draft| {
        start_reply(draft);
        let arguments = json!({ "command": command });
        let call = draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc", "call", "shell", arguments.to_string())
            })
            .unwrap();
        draft
            .apply_decider(|s| {
                s.prepare_provider_tool(call, miso_core::tool::GateRequest::new(arguments))
            })
            .unwrap();
        draft
            .apply_decider(|s| s.start_provider_tool_item(call))
            .unwrap();
    });
    child
}

fn end(daemon: &mut Daemon, child: &Child) {
    daemon.live(LiveChange::ChildEnded {
        session_id: child.session.id(),
        context_breakdown: None,
        outcome: completed(),
    });
}

#[test]
fn a_running_subagents_activity_is_printed_and_a_finished_one_is_never_asked_for() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.lag();
    let live = working(&mut daemon, "cargo test");
    let mut done = working(&mut daemon, "cargo doc");
    daemon.commit_in(&mut done, |draft| {
        draft
            .apply_decider(|s| s.settle_delegation(completed()))
            .unwrap();
    });
    daemon.serve_listing(&[done.snapshot(), live.snapshot()]);
    daemon.serve_subagent(live.snapshot());
    end(&mut daemon, &live);
    daemon.conclude("3.14");

    let result = running.result();
    assert_eq!(result.ended, Ended::Finished);
    assert!(
        result.stderr.contains("> shell(cargo test)"),
        "{}",
        result.stderr
    );
    assert!(!result.stderr.contains("cargo doc"), "{}", result.stderr);
    let asked = daemon.rest();
    assert!(
        !asked
            .iter()
            .any(|call| matches!(call, ClientCall::Turns(params) if params.session_id == done.session.id())),
        "{asked:?}"
    );
}

#[test]
fn a_run_does_not_end_while_a_running_subagent_is_loading() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.lag();
    let child = working(&mut daemon, "cargo test");
    daemon.serve_listing(&[child.snapshot()]);
    let (ask, _) = daemon.next_subagent();
    daemon.conclude("3.14");
    running.goes_on();
    // It ends before the answer arrives, which still holds what it did.
    end(&mut daemon, &child);
    running.goes_on();

    daemon.answer_subagent(ask, child.snapshot());

    let result = running.result();
    assert_eq!(result.ended, Ended::Finished);
    assert!(
        result.stderr.contains("> shell(cargo test)"),
        "{}",
        result.stderr
    );
}

/// `miso stop` while a running Subagent is loading: the run ends as one that lost its Daemon, and
/// asks for nothing more of the one that is going.
#[test]
fn a_stop_while_a_subagent_loads_ends_the_run_and_sends_nothing_more() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.lag();
    let child = working(&mut daemon, "cargo test");
    daemon.serve_listing(&[child.snapshot()]);
    daemon.next_subagent();

    daemon.stop();
    daemon.hang_up();

    let result = running.result();
    assert_eq!(result.ended, Ended::Failed);
    assert!(
        result.stderr.contains("lost the connection to the daemon"),
        "{}",
        result.stderr
    );
    assert!(daemon.rest().is_empty());
}

fn too_big() -> RpcError {
    RpcError::Server(ServerError::Io {
        message: "the message is over the line limit".into(),
    })
}

/// With no copy of it, what waits on the user in it is never seen, so the run could wait forever.
#[test]
fn a_running_subagent_that_does_not_load_ends_the_run_with_the_reason() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.lag();
    let child = working(&mut daemon, "cargo test");
    daemon.serve_listing(&[child.snapshot()]);
    let (ask, _) = daemon.next_subagent();

    daemon.refuse(ask, too_big());

    let result = running.result();
    assert_eq!(result.ended, Ended::Failed);
    assert!(
        result.stderr.contains("could not load a running Subagent")
            && result.stderr.contains("over the line limit")
            && result.stderr.contains("the prompt is still running")
            && result.stderr.ends_with(&daemon.resume_line()),
        "{}",
        result.stderr
    );
}

/// The Cancel on its way stops the Subagent too, so the run sees it settle.
#[test]
fn a_running_subagent_refused_while_a_cancel_is_in_flight_does_not_end_the_run() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.lag();
    let child = working(&mut daemon, "cargo test");
    daemon.serve_listing(&[child.snapshot()]);
    let (ask, _) = daemon.next_subagent();
    running.interrupt();
    let (cancel, action) = daemon.next_request();
    assert!(matches!(action, Action::Cancel { .. }), "{action:?}");

    daemon.refuse(ask, too_big());
    running.goes_on();
    end(&mut daemon, &child);
    let from = daemon.seq();
    daemon.commit(Some(cancel), |draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::UserStop));
    });
    daemon.accept_from(cancel, from);

    let result = running.result();
    assert_eq!(result.ended, Ended::Interrupted, "{}", result.stderr);
    assert!(
        !result.stderr.contains("could not load") && !result.stderr.contains("may still run"),
        "{}",
        result.stderr
    );
}

#[test]
fn a_subagent_that_ended_before_it_was_refused_does_not_fail_the_run() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.lag();
    let child = working(&mut daemon, "cargo test");
    daemon.serve_listing(&[child.snapshot()]);
    let (ask, _) = daemon.next_subagent();
    end(&mut daemon, &child);

    daemon.refuse(ask, too_big());
    daemon.conclude("3.14");

    assert_eq!(running.result().ended, Ended::Finished);
}

#[test]
fn an_older_subagent_that_does_not_load_does_not_fail_the_run() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    let (id, _) = daemon.next_request();
    daemon.accept(id);
    // It runs while the prompt is still queued, so it is not this run's.
    daemon.lag();
    let child = working(&mut daemon, "cargo test");
    daemon.serve_listing(&[child.snapshot()]);
    let (ask, _) = daemon.next_subagent();

    daemon.refuse(ask, too_big());
    daemon.submit_queued();
    daemon.first_event();
    daemon.conclude("3.14");

    assert_eq!(running.result().ended, Ended::Finished);
}

/// Over what one `turns` reply holds, so each turn of it comes in a reply of its own.
fn long_text() -> String {
    "x".repeat(1_200 * 1024)
}

#[test]
fn a_root_of_more_than_one_reply_of_turns_is_opened() {
    let mut draft = SessionDraft::new(Session::default());
    for text in [long_text(), long_text()] {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
    }
    let (mut daemon, running) = launch(draft.into_parts().0, Vec::new(), Launch::default());
    daemon.take_up_prompt();
    daemon.conclude("3.14");

    assert_eq!(running.result().ended, Ended::Finished);
}

#[test]
fn a_run_that_lags_with_a_reply_over_1_mib_goes_on_to_its_real_end() {
    let (mut daemon, running) = launch(Default::default(), Vec::new(), Launch::default());
    let (id, _) = daemon.next_request();
    daemon.lag();
    // The Client misses the lines of its prompt. The reply alone fills the first page, and the
    // prompt's own turn is in the next.
    let turn = daemon.accept(id);
    daemon.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
        start_reply(draft);
    });
    daemon.say(&long_text());
    daemon.serve_attach(Vec::new());
    running.goes_on();

    daemon.conclude(" the end");

    let result = running.result();
    assert_eq!(result.ended, Ended::Finished);
    assert!(result.stdout.contains("the end"), "{}", result.stdout);
}
