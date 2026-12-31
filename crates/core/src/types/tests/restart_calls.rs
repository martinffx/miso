//! What a restart records on a call it cut off, and what it does with a message not yet Ready.

use super::continuation::{FRESH, Run};
use super::*;
use crate::tool::ToolResult;

fn result(run: &Run, id: ItemId) -> ToolResult {
    let tool = run.live.provider_tool_item(id).unwrap();
    tool.result().unwrap().clone()
}

#[test]
fn a_running_call_that_does_not_rerun_records_that_a_restart_interrupted_it() {
    let mut run = Run::new(Session::new());
    run.answering();
    let shell = run.running("shell");
    let unstarted = run.call("read");

    run.recover();

    assert_eq!(result(&run, shell), ToolResult::InterruptedByRestart);
    assert_eq!(run.status(shell), ToolItemStatus::Interrupted);
    assert_eq!(
        result(&run, unstarted),
        ToolResult::Cancelled { output: None }
    );
}

#[test]
fn a_user_shell_call_keeps_the_plain_interrupted_result() {
    let mut run = Run::new(Session::new());
    let (turn, _) = run.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));

    run.recover();

    let call = &run.live.user_turn(turn).unwrap().tool_items()[0];
    assert_eq!(
        call.result(),
        Some(&ToolResult::Interrupted { output: None })
    );
}

fn pending_message(run: &mut Run) -> TurnId {
    run.step(|s| s.create_pending_user_turn(UserMessage::new("go")))
}

#[test]
fn a_message_not_yet_ready_is_work_to_continue_and_to_wake() {
    let mut run = Run::new(Session::new());
    let id = pending_message(&mut run);
    run.step(|s| Ok::<_, ()>(s.record_mode("plan")));

    assert!(run.recover().is_empty());

    assert_eq!(run.user_status(id), UserTurnStatus::Pending);
    assert_eq!(run.live.continuation(), FRESH);
    assert_eq!(run.live.mode_to_continue(), Some("plan"));
    assert!(run.wakes());
}

#[test]
fn abandoning_covers_a_message_not_yet_ready() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.finalize();
    let id = pending_message(&mut run);

    run.step(|s| Ok::<_, ()>(s.abandon_cut_off_work()));

    assert_eq!(run.user_status(id), UserTurnStatus::Done);
    assert_eq!(run.live.continuation(), Continuation::Stopped);
    assert!(!run.wakes());
}
