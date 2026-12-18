//! Assistant turns stream live and are logged when they leave Streaming: the deltas are never
//! events, and the leaving decider's events, folded by `update`, leave the Session the old
//! `&mut` mutator left, in the order replay needs.

use super::*;
use crate::agent::types::event::item_id;
use crate::agent::types::event::{LiveDelta, SessionDraft, SessionEvent};
use crate::agent::types::{
    apply_complete_reasoning, apply_reasoning_summary, apply_response_text,
    apply_start_assistant_turn,
};

fn streaming() -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    session
}

fn turn(session: &Session) -> &AssistantTurn {
    session.turns().last().unwrap().as_assistant().unwrap()
}

fn items(session: &Session) -> Vec<Item> {
    turn(session).items.iter().map(|i| (**i).clone()).collect()
}

/// Runs `decider` on a draft of `session` and returns the Session it leaves and its events.
fn decide<T>(
    session: &Session,
    decider: impl FnOnce(&Session) -> Result<Decided<T>, AssistantTurnUpdateError>,
) -> (T, Session, Vec<SessionEvent>) {
    let mut draft = SessionDraft::new(session.clone());
    let value = draft.apply_decider(decider).unwrap();
    let (next, events, _) = draft.into_parts();
    (value, next, events)
}

fn upserted_items(events: &[SessionEvent]) -> Vec<(Option<ItemId>, Item)> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ItemUpserted { after, item, .. } => Some((*after, (**item).clone())),
            _ => None,
        })
        .collect()
}

/// Appends a tool call through its decider: the Session it leaves is `session`, its events are
/// returned.
fn with_tool(session: &mut Session, call: &str) -> (ItemId, Vec<SessionEvent>) {
    let (id, next, events) = decide(session, |s| {
        s.append_provider_tool_call(format!("fc_{call}"), call, "read", "{}")
    });
    *session = next;
    (id, events)
}

#[test]
fn a_reasoning_response_tool_response_tool_turn_replays_in_order_through_await_resume_and_finalize()
{
    let mut live = streaming();
    let mut log: Vec<SessionEvent> = Vec::new();
    apply_reasoning_summary(&mut live, Some("rs_1".into()), "think").unwrap();
    apply_complete_reasoning(&mut live, Some("rs_1".into()), vec![], vec![], None).unwrap();
    apply_response_text(&mut live, "first").unwrap();
    let (_, events) = with_tool(&mut live, "call_1");
    log.extend(events);
    apply_response_text(&mut live, "second").unwrap();
    let (_, events) = with_tool(&mut live, "call_2");
    log.extend(events);

    let (waiting, next, events) = decide(&live, |s| Ok(s.await_tool_response()));
    assert!(waiting);
    live = next;
    log.extend(events);
    let (resumed, next, events) = decide(&live, |s| Ok(s.resume_assistant_continuation()));
    assert!(resumed);
    live = next;
    log.extend(events);
    let ((), next, events) = decide(&live, |s| s.finalize_assistant_turn());
    live = next;
    log.extend(events);

    let mut replayed = Session::default();
    replayed.set_id_for_test(live.id);
    for event in &log {
        replayed = replayed.fold(event).unwrap();
    }
    replayed.validate_folded().unwrap();

    assert_eq!(items(&replayed).len(), 5);
    assert_eq!(
        replayed.durable_value().unwrap(),
        live.durable_value().unwrap()
    );
}

#[test]
fn a_text_only_streaming_turn_is_logged_only_when_it_finalizes() {
    let mut session = streaming();
    // Every delta is a LiveDelta folded by `stream`; none is a SessionEvent.
    let delta = session.response_text_delta("hello").unwrap();
    assert!(matches!(delta, LiveDelta::TextChunk { .. }));
    session = session.stream(&delta).unwrap();
    apply_response_text(&mut session, " world").unwrap();
    assert!(session.durable_value().unwrap()["turns"] == serde_json::json!([]));

    let ((), finalized, events) = decide(&session, |s| s.finalize_assistant_turn());
    let [
        SessionEvent::TurnUpserted { turn: header, .. },
        SessionEvent::ItemUpserted { after, item, .. },
    ] = &events[..]
    else {
        panic!("a header and the one response, got {events:?}");
    };
    assert_eq!(
        header.as_assistant().unwrap().status(),
        TurnStatus::Finalized
    );
    assert_eq!(*after, None);
    assert!(matches!(&**item, Item::Response(r) if r.text() == "hello world"));
    assert_eq!(turn(&finalized).status(), TurnStatus::Finalized);
}

#[test]
fn deciders_with_nothing_to_leave_emit_no_events() {
    let session = Session::default();
    assert!(session.await_tool_response().events.is_empty());
    assert!(session.resume_assistant_continuation().events.is_empty());
    assert!(
        session
            .interrupt_assistant_turn(Default::default())
            .events
            .is_empty()
    );
    assert!(matches!(
        session.finalize_assistant_turn(),
        Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
    ));
}

#[test]
fn interrupt_logs_the_partial_non_tool_items_with_after() {
    let mut live = streaming();
    apply_reasoning_summary(&mut live, Some("rs_1".into()), "partial").unwrap();
    apply_response_text(&mut live, "so far").unwrap();
    let ids: Vec<ItemId> = items(&live).iter().map(item_id).collect();

    let ((), interrupted, events) =
        decide(
            &live,
            |s| Ok(s.interrupt_assistant_turn(Default::default())),
        );

    let pairs: Vec<(Option<ItemId>, ItemId)> = upserted_items(&events)
        .iter()
        .map(|(after, item)| (*after, item_id(item)))
        .collect();
    assert_eq!(pairs, vec![(None, ids[0]), (Some(ids[0]), ids[1])]);
    assert!(matches!(
        &items(&interrupted)[0],
        Item::Reasoning(r) if r.status() == ReasoningItemStatus::Completed
    ));
}

#[test]
fn interrupt_logs_the_partial_tail_and_the_tool_it_cancels_with_after() {
    let mut live = streaming();
    apply_reasoning_summary(&mut live, Some("rs_1".into()), "partial").unwrap();
    apply_response_text(&mut live, "so far").unwrap();
    let (tool_id, _) = with_tool(&mut live, "call_1");
    apply_response_text(&mut live, "tail").unwrap();
    let ids: Vec<ItemId> = items(&live).iter().map(item_id).collect();

    let ((), interrupted, events) =
        decide(
            &live,
            |s| Ok(s.interrupt_assistant_turn(Default::default())),
        );

    assert!(matches!(
        &events[0],
        SessionEvent::TurnUpserted { turn, .. }
            if turn.as_assistant().unwrap().status() == TurnStatus::Interrupted
    ));
    let logged = upserted_items(&events);
    let pairs: Vec<(Option<ItemId>, ItemId)> = logged
        .iter()
        .map(|(after, item)| (*after, item_id(item)))
        .collect();
    assert_eq!(
        pairs,
        // The reasoning it completed, the tool it cancelled, then the tail.
        vec![
            (None, ids[0]),
            (Some(ids[1]), tool_id),
            (Some(tool_id), ids[3])
        ]
    );
    let held = items(&interrupted);
    assert!(
        matches!(&held[0], Item::Reasoning(r) if r.status() == ReasoningItemStatus::Completed && r.ended_at().is_some())
    );
    assert!(matches!(&held[2], Item::Tool(t) if !t.lifecycle.is_open()));
    assert_eq!(turn(&interrupted).status(), TurnStatus::Interrupted);
    assert!(turn(&interrupted).ended_at().is_some());
}

#[test]
fn leaving_deciders_leave_what_the_mutators_left() {
    let mut live = streaming();
    apply_response_text(&mut live, "hello").unwrap();
    let before = turn(&live).clone();

    let (_, awaiting, _) = decide(&live, |s| Ok(s.await_tool_response()));
    let mut expected = before.clone();
    expected.set_status_for_test(AssistantTurnStatus::AwaitingToolResponse);
    assert_eq!(*turn(&awaiting), expected);

    let (_, resumed, _) = decide(&awaiting, |s| Ok(s.resume_assistant_continuation()));
    assert_eq!(*turn(&resumed), before);

    let ((), finalized, _) = decide(&resumed, |s| s.finalize_assistant_turn());
    let ended_at = turn(&finalized).ended_at().unwrap();
    assert!(ended_at >= before.started_at);
    expected.set_status_for_test(AssistantTurnStatus::Finalized { ended_at });
    assert_eq!(*turn(&finalized), expected);
}

#[test]
fn reasoning_chunks_carry_the_caller_clock_and_completion_carries_the_model_and_end_time() {
    let mut live = streaming();
    apply_reasoning_summary(&mut live, Some("rs_1".into()), "think").unwrap();
    let Item::Reasoning(started) = items(&live).remove(0) else {
        panic!("reasoning");
    };
    assert!(started.started_at().is_some());
    assert_eq!(started.provider_id(), Some("rs_1"));

    let delta = live
        .complete_reasoning_delta(Some("rs_1".into()), vec![], vec!["c".into()], None)
        .unwrap();
    let LiveDelta::ReasoningCompleted {
        item_id,
        provider,
        ended_at,
        ..
    } = delta.clone()
    else {
        panic!("completion");
    };
    assert_eq!(provider, live.settings.model.provider());
    live = live.stream(&delta).unwrap();
    let Item::Reasoning(done) = items(&live).remove(0) else {
        panic!("reasoning");
    };
    assert_eq!(done.id, item_id);
    assert_eq!(done.ended_at(), Some(ended_at));
    assert_eq!(done.provider_profile(), Some(&provider));
    assert_eq!(done.summaries(), vec!["think".to_string()]);
}
