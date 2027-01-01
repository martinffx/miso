//! The Subagents a run loads after it attaches again: the running ones, which it waits for.

use miso_client::ClientCall;
use miso_core::types::{LiveChange, RunOutcome};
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
            .any(|call| matches!(call, ClientCall::Subagent(_))),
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
