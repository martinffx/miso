//! Tool calls, approvals and questions are decided, not mutated: each decider returns the
//! `ItemUpserted` for the tool item (led by the turn header and the turn's earlier items for the
//! first call), and folding them by `update` leaves the Session the old `&mut` mutators left.

use super::*;
use crate::types::event::item_id;
use crate::types::event::{SessionDraft, SessionEvent};
use crate::types::{
    apply_certain_decider, apply_complete_reasoning, apply_decider, apply_reasoning_summary,
    apply_response_text,
};

fn gate_request(input: &str) -> crate::tool::GateRequest {
    crate::tool::GateRequest {
        arguments: serde_json::from_str(input).unwrap(),
        approval: Some(crate::tool::ApprovalRequest {
            subject: crate::tool::ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        }),
        exclusive_resource: None,
    }
}

fn streaming() -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    session
}

fn turn(session: &Session) -> &AssistantTurn {
    session.turns().last().unwrap().as_assistant().unwrap()
}

/// Runs `decider` on a draft of `session`: the value, the Session it leaves and its events.
fn decide<T, E>(
    session: &Session,
    decider: impl FnOnce(&Session) -> Result<Decided<T>, E>,
) -> Result<(T, Session, Vec<SessionEvent>), E> {
    let mut draft = SessionDraft::new(session.clone());
    let value = draft.apply_decider(decider)?;
    let (next, events, _) = draft.into_parts();
    Ok((value, next, events))
}

fn upserted(event: &SessionEvent) -> (&Item, Option<ItemId>) {
    match event {
        SessionEvent::ItemUpserted { item, after, .. } => (item, *after),
        other => panic!("expected an ItemUpserted, got {other:?}"),
    }
}

fn tool_of(item: &Item) -> &ToolItem {
    match item {
        Item::Tool(tool) => tool,
        other => panic!("expected a tool item, got {other:?}"),
    }
}

/// Appends a shell call through its decider, returning the Session it leaves and the events.
fn append(session: &Session, call: &str) -> (ItemId, Session, Vec<SessionEvent>) {
    decide(session, |s| {
        s.append_provider_tool_call(format!("fc_{call}"), call, "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap()
}

/// A Streaming turn holding a shell call prepared and waiting for approval.
fn awaiting_approval() -> (Session, ItemId) {
    let (id, session, _) = append(&streaming(), "call_1");
    let (_, session, _) = decide(&session, |s| {
        s.prepare_provider_tool(id, gate_request(r#"{"command":"pwd"}"#))
    })
    .unwrap();
    (session, id)
}

#[test]
fn the_first_tool_call_of_a_streaming_turn_emits_the_turn_header_and_the_tool_item() {
    let mut session = streaming();
    apply_reasoning_summary(&mut session, Some("rs_1".into()), "think").unwrap();
    apply_complete_reasoning(&mut session, Some("rs_1".into()), vec![], vec![], None).unwrap();
    apply_response_text(&mut session, "first").unwrap();

    let (id, next, events) = append(&session, "call_1");

    let [header, reasoning, response, tool] = &events[..] else {
        panic!("header, reasoning, response and tool, got {events:?}");
    };
    let SessionEvent::TurnUpserted { turn: logged, .. } = header else {
        panic!("the turn header comes first, got {header:?}");
    };
    assert_eq!(
        logged.as_assistant().unwrap().status,
        AssistantTurnStatus::Streaming
    );
    let (reasoning, after) = upserted(reasoning);
    assert!(matches!(reasoning, Item::Reasoning(_)));
    assert_eq!(after, None);
    let (response_item, after_response) = upserted(response);
    assert!(matches!(response_item, Item::Response(_)));
    assert_eq!(after_response, Some(item_id(reasoning)));
    let (tool, after_tool) = upserted(tool);
    assert_eq!(tool_of(tool).id, id);
    assert_eq!(tool_of(tool).status(), ToolItemStatus::Pending);
    assert_eq!(after_tool, Some(item_id(response_item)));
    assert_eq!(turn(&next).items.len(), 3);
}

#[test]
fn a_later_tool_call_logs_the_items_since_the_last_tool_and_no_header() {
    let (_, session, _) = append(&streaming(), "call_1");
    let mut session = session;
    apply_response_text(&mut session, "second").unwrap();
    let first = item_id(&turn(&session).items[0]);

    let (id, _, events) = append(&session, "call_2");

    let [response, tool] = &events[..] else {
        panic!("the response and the tool only, got {events:?}");
    };
    let (response, after) = upserted(response);
    assert!(matches!(response, Item::Response(_)));
    assert_eq!(after, Some(first));
    let (tool, after_tool) = upserted(tool);
    assert_eq!(tool_of(tool).id, id);
    assert_eq!(after_tool, Some(item_id(response)));
}

#[test]
fn approve_settle_deny_and_cancel_each_emit_one_item_upserted_with_the_new_lifecycle() {
    let (session, id) = awaiting_approval();
    let one = |events: &[SessionEvent], status| {
        let [event] = events else {
            panic!("one ItemUpserted, got {events:?}");
        };
        assert_eq!(tool_of(upserted(event).0).status(), status);
    };

    let (_, approved, events) =
        decide(&session, |s| s.approve_provider_tool(id, Approver::Auto)).unwrap();
    one(&events, ToolItemStatus::Approved);

    let (_, running, events) = decide(&approved, |s| s.start_provider_tool_item(id)).unwrap();
    one(&events, ToolItemStatus::Running);

    let result = crate::tool::ToolResult::from_execution(Ok("done".into()), true);
    let (_, _, events) = decide(&running, |s| s.settle_provider_tool(id, result)).unwrap();
    one(&events, ToolItemStatus::Completed);

    let denied =
        crate::tool::ToolResult::from_execution(Err(crate::tool::ToolError::denied("no")), false);
    let (_, denied_session, events) =
        decide(&session, |s| s.settle_provider_tool(id, denied)).unwrap();
    one(&events, ToolItemStatus::Denied);
    assert_eq!(
        denied_session.tool_item_status(id),
        Some(ToolItemStatus::Denied)
    );

    let (cancelled, cancelled_session, events) = decide(&session, |s| {
        Ok::<_, ToolItemUpdateError>(s.cancel_running_tool_items())
    })
    .unwrap();
    assert!(cancelled);
    one(&events, ToolItemStatus::Cancelled);
    assert_eq!(
        cancelled_session.tool_item_status(id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[test]
fn cancelling_with_nothing_open_decides_no_events() {
    let session = streaming();
    let (cancelled, next, events) = decide(&session, |s| {
        Ok::<_, ToolItemUpdateError>(s.cancel_running_tool_items())
    })
    .unwrap();
    assert!(!cancelled);
    assert!(events.is_empty());
    assert!(next.same(&session));
}

#[test]
fn a_duplicate_decision_is_rejected_without_events_and_leaves_the_session_untouched() {
    let (session, id) = awaiting_approval();
    let (_, approved, _) =
        decide(&session, |s| s.approve_provider_tool(id, Approver::Auto)).unwrap();

    let mut again = approved.clone();
    let result = apply_decider(&mut again, |s| s.approve_provider_tool(id, Approver::Auto));

    assert_eq!(result, Err(ToolItemUpdateError::InvalidToolStatus));
    assert!(again.same(&approved));
    assert!(approved.approve_provider_tool(id, Approver::Auto).is_err());
}

#[test]
fn a_refused_call_decides_no_events() {
    let session = streaming();
    let (_, with_call, _) = append(&session, "call_1");
    assert!(
        with_call
            .append_provider_tool_call("fc_other", "call_1", "shell", "")
            .is_err()
    );
    assert!(
        session
            .append_provider_tool_call("", "call_x", "shell", "")
            .is_err()
    );
}

#[test]
fn an_external_call_completed_after_a_delegation_replays_its_last_update() {
    use crate::types::{ActivityUpdate, ExternalStatus};
    let mut live = streaming();
    let mut replayed = Session::default();
    replayed.set_id_for_test(live.id);
    let status_change = |s: &Session, status| {
        s.external_activity_delta(ActivityUpdate {
            call_id: "read".into(),
            title: None,
            status: Some(status),
            output: None,
        })
        .unwrap()
    };
    live = live
        .stream(&status_change(&live, ExternalStatus::InProgress))
        .unwrap();
    let (_, mut live, mut log) = append(&live, "mcp");
    live = live
        .stream(&status_change(&live, ExternalStatus::Completed))
        .unwrap();
    let (_, live, events) = decide(&live, |s| {
        Ok::<_, AssistantTurnUpdateError>(s.interrupt_assistant_turn(Default::default()))
    })
    .unwrap();
    log.extend(events);
    for event in &log {
        replayed = replayed.fold(event).unwrap();
    }
    replayed.validate_folded().unwrap();
    assert_eq!(turn(&replayed), turn(&live));
    assert!(
        matches!(&*turn(&replayed).items()[0], Item::External(a) if a.status()==ExternalStatus::Completed)
    );
}

#[test]
fn a_reasoning_response_tool_response_tool_turn_replays_to_the_live_session_by_value() {
    let mut live = streaming();
    let mut log: Vec<SessionEvent> = Vec::new();
    let mut take = |live: &mut Session, events: Vec<SessionEvent>, next: Session| {
        *live = next;
        log.extend(events);
    };
    apply_reasoning_summary(&mut live, Some("rs_1".into()), "think").unwrap();
    apply_complete_reasoning(&mut live, Some("rs_1".into()), vec![], vec![], None).unwrap();
    apply_response_text(&mut live, "first").unwrap();
    let (first, next, events) = append(&live, "call_1");
    take(&mut live, events, next);
    apply_response_text(&mut live, "second").unwrap();
    let (second, next, events) = append(&live, "call_2");
    take(&mut live, events, next);
    for id in [first, second] {
        let (_, next, events) = decide(&live, |s| {
            s.prepare_provider_tool(id, gate_request(r#"{"command":"pwd"}"#))
        })
        .unwrap();
        take(&mut live, events, next);
    }
    let (waiting, next, events) = decide(&live, |s| {
        Ok::<_, ToolItemUpdateError>(s.await_tool_response())
    })
    .unwrap();
    assert!(waiting);
    take(&mut live, events, next);
    let (_, next, events) =
        decide(&live, |s| s.approve_provider_tool(first, Approver::Auto)).unwrap();
    take(&mut live, events, next);
    let denied =
        crate::tool::ToolResult::from_execution(Err(crate::tool::ToolError::denied("no")), false);
    let (_, next, events) = decide(&live, |s| s.settle_provider_tool(second, denied)).unwrap();
    take(&mut live, events, next);
    let (_, next, events) = decide(&live, |s| s.start_provider_tool_item(first)).unwrap();
    take(&mut live, events, next);
    let done = crate::tool::ToolResult::from_execution(Ok("ok".into()), true);
    let (_, next, events) = decide(&live, |s| s.settle_provider_tool(first, done)).unwrap();
    take(&mut live, events, next);
    let (_, next, events) = decide(&live, |s| {
        Ok::<_, AssistantTurnUpdateError>(s.resume_assistant_continuation())
    })
    .unwrap();
    take(&mut live, events, next);
    let (_, next, events) = decide(&live, |s| s.finalize_assistant_turn()).unwrap();
    take(&mut live, events, next);

    let mut replayed = Session::default();
    replayed.set_id_for_test(live.id);
    for event in &log {
        replayed = replayed.fold(event).unwrap();
    }
    replayed.validate_folded().unwrap();

    assert_eq!(turn(&replayed).items.len(), 5);
    assert_eq!(
        replayed.durable_value().unwrap(),
        live.durable_value().unwrap()
    );
}

#[test]
fn withdrawing_asked_questions_cancels_only_the_waiting_questions() {
    let (call, session, _) = decide(&streaming(), |s| {
        s.append_provider_tool_call("fc_q", "call_q", "question", QUESTION_INPUT)
    })
    .unwrap();
    let (_, session, events) = decide(&session, |s| s.ask_provider_question(call)).unwrap();
    assert_eq!(events.len(), 1);
    let mut session = session;
    apply_certain_decider(&mut session, |s| s.await_tool_response());
    let (_, session, events) = decide(&session, |s| {
        Ok::<_, ToolItemUpdateError>(s.withdraw_asked_questions())
    })
    .unwrap();
    let [event] = &events[..] else {
        panic!("one ItemUpserted, got {events:?}");
    };
    assert_eq!(
        tool_of(upserted(event).0).status(),
        ToolItemStatus::Interrupted
    );
    assert!(session.asked_questions().is_empty());
}

#[test]
fn an_ordinary_question_cannot_fail_while_waiting_for_an_answer() {
    let (call, session, _) = decide(&streaming(), |s| {
        s.append_provider_tool_call("fc_q", "call_q", "question", QUESTION_INPUT)
    })
    .unwrap();
    let (_, mut waiting, _) = decide(&session, |s| s.ask_provider_question(call)).unwrap();
    apply_certain_decider(&mut waiting, |s| s.await_tool_response());
    let failed = crate::tool::ToolResult::from_execution(
        Err(crate::tool::ToolError::failure(
            "plan_file",
            "Draft removed",
        )),
        false,
    );
    assert!(decide(&waiting, |s| s.settle_provider_tool(call, failed)).is_err());
    assert_eq!(waiting.asked_questions().len(), 1);
}
