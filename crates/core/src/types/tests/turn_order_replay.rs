//! A turn logged while an assistant turn is still streaming replays after that turn's header
//! is logged: `TurnUpserted.after` names the nearest turn already logged, so the log replays to
//! the order the Session held, by value.

use super::*;
use crate::types::event::{ApplyError, SessionDraft, SessionEvent};
use crate::types::{
    apply_complete_reasoning, apply_reasoning_summary, apply_response_text,
    apply_start_assistant_turn,
};

/// A live Session and the events its deciders have logged, in order.
struct Run {
    live: Session,
    log: Vec<SessionEvent>,
}

impl Run {
    fn new() -> Self {
        Self {
            live: Session::default(),
            log: Vec::new(),
        }
    }

    fn step<T, E: std::fmt::Debug>(
        &mut self,
        decider: impl FnOnce(&Session) -> Result<Decided<T>, E>,
    ) -> T {
        let mut draft = SessionDraft::new(self.live.clone());
        let value = draft.apply_decider(decider).unwrap();
        let (next, events, _) = draft.into_parts();
        self.live = next;
        self.log.extend(events);
        value
    }

    fn certain<T>(&mut self, decider: impl FnOnce(&Session) -> Decided<T>) -> T {
        self.step(|s| Ok::<_, ApplyError>(decider(s)))
    }

    /// A user turn sent and answered: pending, ready, submitting, done.
    fn user_turn_done(&mut self, text: &str) {
        let id = self.step(|s| s.create_pending_user_turn(UserMessage::new(text)));
        self.step(|s| s.mark_user_turn_ready(id));
        let selected = self.certain(|s| s.select_ready_user_turns());
        self.step(|s| s.mark_submitting_user_turns_done(&selected));
    }

    /// The Session the log replays to, which must equal the live one by value.
    fn assert_replays_to_live(&self) {
        let mut replayed = Session::default();
        replayed.set_id_for_test(self.live.id);
        for event in &self.log {
            replayed = replayed.fold(event).unwrap();
        }
        replayed.validate_folded().unwrap();
        assert_eq!(
            replayed.durable_value().unwrap(),
            self.live.durable_value().unwrap()
        );
    }
}

fn kinds(session: &Session) -> Vec<&'static str> {
    session
        .turns()
        .iter()
        .map(|turn| match &**turn {
            Turn::User(_) => "user",
            Turn::Assistant(_) => "assistant",
            Turn::DelegatedResult(_) => "result",
            Turn::DelegatedMessage(_) => "message",
            Turn::Summary(_) => "summary",
        })
        .collect()
}

fn child_of(parent: &Session) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        )
        .with_outcome(Some(RunOutcome::Completed {
            response: "done".into(),
        })),
    )
}

#[test]
fn a_steering_turn_created_mid_stream_replays_after_the_streaming_turn_it_followed() {
    let mut run = Run::new();
    run.user_turn_done("first");
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "partial").unwrap();
    run.step(|s| s.create_pending_user_turn(UserMessage::new("steer")));
    assert_eq!(kinds(&run.live), ["user", "assistant", "user"]);

    run.step(|s| s.finalize_assistant_turn());

    assert_eq!(kinds(&run.live), ["user", "assistant", "user"]);
    run.assert_replays_to_live();
}

#[test]
fn a_steering_turn_promoted_after_the_assistant_terminal_state_replays_in_order() {
    let mut run = Run::new();
    run.user_turn_done("first");
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "partial").unwrap();
    let steering = run.step(|s| s.create_pending_user_turn(UserMessage::new("steer")));
    run.step(|s| s.finalize_assistant_turn());
    run.step(|s| s.mark_user_turn_ready(steering));
    let selected = run.certain(|s| s.select_ready_user_turns());
    run.step(|s| s.mark_submitting_user_turns_done(&selected));

    assert_eq!(kinds(&run.live), ["user", "assistant", "user"]);
    run.assert_replays_to_live();
}

#[test]
fn a_steering_turn_created_after_a_tool_call_replays_in_order() {
    let mut run = Run::new();
    run.user_turn_done("first");
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "reading").unwrap();
    run.step(|s| s.append_provider_tool_call("fc_1", "call_1", "read", "{}"));
    run.step(|s| s.create_pending_user_turn(UserMessage::new("steer")));
    apply_response_text(&mut run.live, "more").unwrap();
    run.step(|s| s.finalize_assistant_turn());

    assert_eq!(kinds(&run.live), ["user", "assistant", "user"]);
    run.assert_replays_to_live();
}

#[test]
fn a_message_queued_before_the_first_event_replays_below_the_reply() {
    let mut run = Run::new();
    let first = run.step(|s| s.create_pending_user_turn(UserMessage::new("one")));
    run.step(|s| s.mark_user_turn_ready(first));
    let selected = run.certain(|s| s.select_ready_user_turns());
    let queued = run.step(|s| s.create_pending_user_turn(UserMessage::new("two")));
    run.step(|s| s.mark_user_turn_ready(queued));
    run.step(|s| s.mark_submitting_user_turns_done(&selected));
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "answer one").unwrap();
    run.step(|s| s.finalize_assistant_turn());

    assert_eq!(kinds(&run.live), ["user", "assistant", "user"]);
    run.assert_replays_to_live();
}

#[test]
fn a_child_result_imported_mid_stream_replays_after_the_streaming_turn() {
    let mut run = Run::new();
    run.user_turn_done("first");
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "partial").unwrap();
    let child = child_of(&run.live);
    assert!(run.certain(|s| s.import_child_result(&child)));
    assert_eq!(kinds(&run.live), ["user", "assistant", "result"]);

    run.step(|s| s.finalize_assistant_turn());

    assert_eq!(kinds(&run.live), ["user", "assistant", "result"]);
    run.assert_replays_to_live();
}

#[test]
fn selecting_a_result_a_turn_never_saw_moves_it_behind_that_turn() {
    let mut run = Run::new();
    run.user_turn_done("first");
    let child = child_of(&run.live);
    assert!(run.certain(|s| s.import_child_result(&child)));
    run.certain(|s| s.select_child_results());
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "reply").unwrap();
    run.step(|s| s.finalize_assistant_turn());
    run.certain(|s| s.revert_child_results());
    assert_eq!(kinds(&run.live), ["user", "result", "assistant"]);

    run.certain(|s| s.select_child_results());

    assert_eq!(kinds(&run.live), ["user", "assistant", "result"]);
    run.assert_replays_to_live();
}

#[test]
fn selecting_child_results_mid_stream_keeps_them_after_the_streaming_turn() {
    let mut run = Run::new();
    run.user_turn_done("first");
    let child = child_of(&run.live);
    assert!(run.certain(|s| s.import_child_result(&child)));
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_response_text(&mut run.live, "partial").unwrap();

    run.certain(|s| s.select_child_results());
    assert_eq!(kinds(&run.live), ["user", "assistant", "result"]);
    run.step(|s| s.finalize_assistant_turn());

    run.assert_replays_to_live();
}

#[test]
fn a_reasoning_item_changed_after_a_tool_call_logged_it_is_logged_again() {
    let mut run = Run::new();
    run.user_turn_done("first");
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_reasoning_summary(&mut run.live, Some("rs_1".into()), "think").unwrap();
    run.step(|s| s.append_provider_tool_call("fc_1", "call_1", "read", "{}"));

    // The reasoning item stays Running in the log until its completion is logged.
    let delta = run
        .live
        .complete_reasoning_delta(
            Some("rs_1".into()),
            vec!["thought".into()],
            vec![],
            Some("sealed".into()),
        )
        .unwrap();
    let event = run.live.logged_reasoning_change(&delta).unwrap();
    run.live = run.live.stream(&delta).unwrap();
    run.log.push(event);

    let held = run.live.turns().last().unwrap().as_assistant().unwrap();
    assert!(matches!(
        &*held.items[0],
        Item::Reasoning(r) if r.status() == ReasoningItemStatus::Completed
    ));
    run.step(|s| s.finalize_assistant_turn());
    run.assert_replays_to_live();
}

#[test]
fn a_reasoning_item_no_tool_call_has_logged_needs_no_event() {
    let mut run = Run::new();
    apply_start_assistant_turn(&mut run.live).unwrap();
    apply_reasoning_summary(&mut run.live, Some("rs_1".into()), "think").unwrap();
    let delta = run
        .live
        .complete_reasoning_delta(Some("rs_1".into()), vec![], vec![], None)
        .unwrap();
    assert!(run.live.logged_reasoning_change(&delta).is_none());
    apply_complete_reasoning(&mut run.live, Some("rs_1".into()), vec![], vec![], None).unwrap();
}
