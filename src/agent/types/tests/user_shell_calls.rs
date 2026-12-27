//! User Shell Calls in the Session: begin and settle, Recorded selection, revert and recovery,
//! and the durable placement rule.
use super::*;
use crate::agent::types::event::SessionEvent;
use crate::agent::types::{apply_certain_decider, apply_decider};
use crate::miso_core::tool::{ToolError, ToolOutput, ToolResult};

fn begin(session: &mut Session, command: &str) -> (TurnId, ItemId) {
    apply_certain_decider(session, |s| s.begin_user_shell_call(command))
}

fn settle(session: &mut Session, turn_id: TurnId, result: ToolResult) {
    apply_decider(session, |s| s.settle_user_shell_call(turn_id, result)).unwrap();
}

fn completed(text: &str) -> ToolResult {
    ToolResult::Completed {
        output: ToolOutput::from(text),
    }
}

fn status_of(session: &Session, id: TurnId) -> UserTurnStatus {
    session.user_turn(id).unwrap().status()
}

/// A Session holding one Submitting turn made by `make`: selected from Recorded or Ready.
fn submitting_batch(prompt: bool) -> (Session, TurnId) {
    let mut session = Session::default();
    let id = if prompt {
        let id = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new("hi"))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
        id
    } else {
        let (id, _) = begin(&mut session, "ls");
        settle(&mut session, id, completed("a"));
        id
    };
    assert_eq!(
        apply_certain_decider(&mut session, |s| s.select_ready_user_turns()),
        vec![id]
    );
    (session, id)
}

#[test]
fn begin_creates_a_materializing_turn_with_a_running_shell_item() {
    let mut session = Session::default();
    let (turn_id, item_id) = begin(&mut session, "git status");

    let user = session.user_turn(turn_id).unwrap();
    assert_eq!(user.status(), UserTurnStatus::Materializing);
    assert_eq!(user.text(), "!git status");
    let tool = &user.tool_items()[0];
    assert_eq!(tool.id(), item_id);
    assert_eq!(tool.name(), "shell");
    assert_eq!(tool.status(), ToolItemStatus::Running);
    assert_eq!(
        tool.canonical_arguments(),
        Some(&serde_json::json!({"command": "git status"}))
    );
    assert!(tool.approval().is_none());
    assert_eq!(session.open_accumulation_turn_id(), None);
    session.assert_round_trips_for_test();
}

#[test]
fn begin_closes_steering_accumulation_and_works_beside_a_pending_turn() {
    let mut session = Session::default();
    let pending = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("steer"))
    })
    .unwrap();
    assert_eq!(session.open_accumulation_turn_id(), Some(pending));

    let (shell, _) = begin(&mut session, "pwd");

    assert_eq!(session.open_accumulation_turn_id(), None);
    assert_eq!(session.pending_user_turn_id(), Some(pending));
    assert_eq!(status_of(&session, shell), UserTurnStatus::Materializing);
    assert!(
        apply_decider(&mut session, |s| {
            s.append_to_user_turn(pending, UserMessage::new("later"))
        })
        .is_err()
    );
}

#[test]
fn settling_with_any_result_records_the_turn() {
    let results = [
        (completed("exit code: 1"), ToolItemStatus::Completed),
        (
            ToolResult::Failed {
                code: "spawn".into(),
                message: "no shell".into(),
            },
            ToolItemStatus::Failed,
        ),
        (
            ToolResult::from_execution(
                Err(ToolError::Cancelled {
                    output: Some(ToolOutput::from("partial")),
                }),
                true,
            ),
            ToolItemStatus::Interrupted,
        ),
        (
            ToolResult::from_execution(Err(ToolError::cancelled()), false),
            ToolItemStatus::Cancelled,
        ),
    ];
    for (result, expected) in results {
        let mut session = Session::default();
        let (turn_id, _) = begin(&mut session, "make");
        settle(&mut session, turn_id, result);

        let user = session.user_turn(turn_id).unwrap();
        assert_eq!(user.status(), UserTurnStatus::Recorded, "{expected:?}");
        assert_eq!(user.tool_items()[0].status(), expected);
        session.assert_round_trips_for_test();
    }
}

#[test]
fn settling_refuses_an_unknown_settled_or_denied_call() {
    let mut session = Session::default();
    let (turn_id, _) = begin(&mut session, "ls");
    assert!(
        apply_decider(&mut session, |s| {
            s.settle_user_shell_call(TurnId::new_v4(), completed("x"))
        })
        .is_err()
    );
    let denied = ToolResult::Denied {
        message: "no".into(),
    };
    assert!(apply_decider(&mut session, |s| s.settle_user_shell_call(turn_id, denied)).is_err());
    assert_eq!(status_of(&session, turn_id), UserTurnStatus::Materializing);

    settle(&mut session, turn_id, completed("x"));
    let before = session.clone();
    assert!(
        apply_decider(&mut session, |s| {
            s.settle_user_shell_call(turn_id, completed("again"))
        })
        .is_err()
    );
    assert!(session.same(&before));
}

#[test]
fn selection_takes_ready_and_recorded_turns_in_session_order() {
    let mut session = Session::default();
    let (first, _) = begin(&mut session, "ls");
    settle(&mut session, first, completed("a"));
    let ready = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("prompt"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(ready)).unwrap();
    let (last, _) = begin(&mut session, "pwd");
    settle(&mut session, last, completed("b"));

    assert!(session.has_recorded_user_turn());
    assert_eq!(
        apply_certain_decider(&mut session, |s| s.select_ready_user_turns()),
        vec![first, ready, last]
    );
    assert_eq!(session.submitting_user_turn_ids(), vec![first, ready, last]);
}

#[test]
fn a_lone_recorded_turn_is_not_ready() {
    let mut session = Session::default();
    let (id, _) = begin(&mut session, "ls");
    assert!(!session.has_recorded_user_turn());
    settle(&mut session, id, completed("a"));

    assert!(session.has_recorded_user_turn());
    assert!(!session.has_ready_user_turn());
}

#[test]
fn reverting_returns_a_shell_turn_to_recorded_and_a_prompt_to_ready() {
    for (prompt, expected) in [
        (false, UserTurnStatus::Recorded),
        (true, UserTurnStatus::Ready),
    ] {
        let (mut session, id) = submitting_batch(prompt);
        apply_decider(&mut session, |s| {
            s.revert_submitting_user_turns_to_ready(&[id])
        })
        .unwrap();
        assert_eq!(status_of(&session, id), expected, "prompt: {prompt}");
    }
}

#[test]
fn startup_recovery_returns_a_shell_turn_to_recorded_and_a_prompt_to_ready() {
    for (prompt, expected) in [
        (false, UserTurnStatus::Recorded),
        (true, UserTurnStatus::Ready),
    ] {
        let (mut session, id) = submitting_batch(prompt);
        apply_certain_decider(&mut session, |s| s.recover_submitting_user_turns());
        assert_eq!(status_of(&session, id), expected, "prompt: {prompt}");
    }
}

fn shell_tool(lifecycle: ToolItemLifecycle) -> ToolItem {
    let mut tool = ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None)
        .with_origin(ToolItemOrigin::user_context("call_miso_shell_1"));
    tool.lifecycle = lifecycle.into();
    tool
}

fn session_with_shell_tool(tool: ToolItem, status: UserTurnStatus) -> Session {
    Session::with_turns_for_test(vec![Turn::User(
        UserTurn::for_test(Uuid::new_v4(), Utc::now(), &["!ls"], status).with_tool_item(tool),
    )])
}

#[test]
fn validation_accepts_a_settled_shell_item_in_any_status() {
    let settled = || {
        shell_tool(ToolItemLifecycle::fixture_lifecycle(
            ToolItemStatus::Completed,
            Some(completed("ok")),
        ))
    };
    for status in [
        UserTurnStatus::Materializing,
        UserTurnStatus::Ready,
        UserTurnStatus::Recorded,
        UserTurnStatus::Submitting,
        UserTurnStatus::Done,
    ] {
        session_with_shell_tool(settled(), status).assert_round_trips_for_test();
    }
}

#[test]
fn validation_accepts_a_running_shell_item_only_while_materializing() {
    let running = || shell_tool(ToolItemLifecycle::running_without_gate());
    session_with_shell_tool(running(), UserTurnStatus::Materializing).assert_round_trips_for_test();
    for status in [
        UserTurnStatus::Ready,
        UserTurnStatus::Recorded,
        UserTurnStatus::Submitting,
        UserTurnStatus::Done,
    ] {
        let json = serde_json::to_string(&session_with_shell_tool(running(), status)).unwrap();
        assert!(Session::from_json_for_test(&json).is_err(), "{status:?}");
    }
}

#[test]
fn validation_still_rejects_other_user_tools_that_are_not_completed_snapshots() {
    let mut write = shell_tool(ToolItemLifecycle::running_without_gate());
    write.name = "write".into();
    let json = serde_json::to_string(&session_with_shell_tool(
        write,
        UserTurnStatus::Materializing,
    ))
    .unwrap();
    assert!(Session::from_json_for_test(&json).is_err());
}

#[test]
fn a_recorded_turn_replays_from_its_logged_events() {
    let mut session = Session::default();
    let begun = session.begin_user_shell_call("ls");
    let turn_id = begun.value.0;
    let mut logged = begun.events;
    for event in &logged {
        session = session.update(event).unwrap();
    }
    let settled = session
        .settle_user_shell_call(turn_id, completed("a"))
        .unwrap();
    logged.extend(settled.events);

    // Each event survives its log line, then folds into the same Session.
    let replayed = logged
        .iter()
        .map(|event| serde_json::from_str::<SessionEvent>(&serde_json::to_string(event).unwrap()))
        .fold(Session::default(), |held, event| {
            held.update(&event.unwrap()).unwrap()
        });

    assert_eq!(status_of(&replayed, turn_id), UserTurnStatus::Recorded);
    assert_eq!(replayed.user_turn(turn_id).unwrap().text(), "!ls");
    assert_eq!(
        replayed.user_turn(turn_id).unwrap().tool_items()[0].status(),
        ToolItemStatus::Completed
    );
}

#[test]
fn recovery_settles_a_running_shell_call_as_failed_and_records_its_turn() {
    let mut session = Session::default();
    let (turn_id, _) = begin(&mut session, "make");

    apply_certain_decider(&mut session, |s| s.recover_running_user_shell_calls());

    let user = session.user_turn(turn_id).unwrap();
    assert_eq!(user.status(), UserTurnStatus::Recorded);
    assert_eq!(user.tool_items()[0].status(), ToolItemStatus::Failed);
    assert!(format!("{:?}", user.tool_items()[0].result()).contains("interrupted by restart"));
    // Nothing was removed, so nothing is restored to the Composer.
    assert!(
        apply_certain_decider(&mut session, |s| s.recover_materializing_user_turns()).is_empty()
    );
    assert!(session.pending_restorations().is_empty());
    session.assert_round_trips_for_test();
}

#[test]
fn recovery_leaves_settled_shell_calls_and_other_turns_alone() {
    let mut session = Session::default();
    let (done, _) = begin(&mut session, "ls");
    settle(&mut session, done, completed("a"));
    let pending = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hi"))
    })
    .unwrap();
    let before = session.clone();

    apply_certain_decider(&mut session, |s| s.recover_running_user_shell_calls());

    assert!(session.same(&before));
    assert_eq!(status_of(&session, done), UserTurnStatus::Recorded);
    assert_eq!(status_of(&session, pending), UserTurnStatus::Pending);
}

#[test]
fn a_running_shell_call_is_no_turn_a_loading_message_joins() {
    let mut session = Session::default();
    let (turn_id, _) = begin(&mut session, "sleep 30");
    assert_eq!(status_of(&session, turn_id), UserTurnStatus::Materializing);

    assert_eq!(session.materializing_user_turn_id(), None);
}
