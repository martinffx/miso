use super::*;
use crate::identity::Same;
use crate::types::event::{SessionDraft, SessionEvent, SessionField};

const CUT_OFF: Continuation = Continuation::Allowed { cut_offs: 3 };
const FRESH: Continuation = Continuation::Allowed { cut_offs: 0 };

/// A live Session and every event that built it, from its `Created` on.
struct Run {
    live: Session,
    log: Vec<SessionEvent>,
}

impl Run {
    fn new(session: Session) -> Self {
        let created = SessionEvent::Created {
            id: session.id(),
            kind: session.kind().clone(),
            origin: crate::project::SessionOrigin::new("/work".into(), "/work".into()).unwrap(),
            branch: None,
            created_at: Utc::now(),
            session: Box::new(session.clone()),
        };
        Self {
            live: session,
            log: vec![created],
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

    fn set(&mut self, continuation: Continuation) {
        let event = SessionEvent::SessionSet(SessionField::Continuation(continuation));
        self.live = self.live.update(&event).unwrap();
        self.log.push(event);
    }

    fn upsert(&mut self, turn: &Turn) {
        let event = SessionEvent::TurnUpserted {
            turn: TurnHeader::from(turn),
            after: None,
        };
        self.live = self.live.update(&event).unwrap();
        self.log.push(event);
    }

    fn queue_user_turn(&mut self) -> TurnId {
        let id = self.step(|s| s.create_pending_user_turn(UserMessage::new("go")));
        self.step(|s| s.mark_user_turn_ready(id));
        id
    }

    fn select(&mut self) {
        self.step(|s| Ok::<_, ()>(s.select_ready_user_turns()));
    }

    fn assert_replays_to_live(&self) {
        let mut replayed = Session::default();
        for event in &self.log {
            replayed = replayed.fold(event).unwrap();
        }
        replayed.validate_folded().unwrap();
        assert_eq!(replayed.continuation(), self.live.continuation());
        assert_eq!(
            replayed.durable_value().unwrap(),
            self.live.durable_value().unwrap()
        );
    }
}

#[test]
fn a_stored_session_without_the_field_is_allowed_with_no_cut_offs() {
    let stored = serde_json::to_value(Session::new()).unwrap();

    assert!(stored.get("continuation").is_none());
    let session = Session::from_value_for_test(stored).unwrap();
    assert_eq!(session.continuation(), FRESH);
}

#[test]
fn a_change_is_seen_by_same_and_survives_replay_and_a_snapshot() {
    for continuation in [CUT_OFF, Continuation::Stopped] {
        let mut run = Run::new(Session::new());
        let before = run.live.clone();
        run.set(continuation);

        assert!(!before.same(&run.live));
        run.assert_replays_to_live();
        let stored = serde_json::to_value(run.live.logged_snapshot()).unwrap();
        let parsed = Session::from_value_for_test(stored).unwrap();
        assert_eq!(parsed.continuation(), continuation);
        // A Session created already holding it replays to the same.
        Run::new(run.live).assert_replays_to_live();
    }
}

#[test]
fn a_finalized_assistant_turn_resets_the_count() {
    let mut run = Run::new(Session::new());
    run.set(CUT_OFF);
    run.upsert(&assistant_turn(TurnStatus::Interrupted, vec![]));
    assert_eq!(run.live.continuation(), CUT_OFF);

    run.upsert(&assistant_turn(TurnStatus::Finalized, vec![]));

    assert_eq!(run.live.continuation(), FRESH);
    run.assert_replays_to_live();
}

#[test]
fn a_new_user_turn_resets_the_count() {
    let mut run = Run::new(Session::new());
    run.set(CUT_OFF);

    run.step(|s| s.create_pending_user_turn(UserMessage::new("go")));

    assert_eq!(run.live.continuation(), FRESH);
    run.assert_replays_to_live();
}

#[test]
fn an_opened_assignment_resets_the_count() {
    let metadata = DelegationMetadata::new(
        Uuid::new_v4(),
        "spawn-1".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Inspection".into(),
    )
    .settled(RunOutcome::Completed {
        response: "done".into(),
    });
    let mut run = Run::new(Session::delegated(Default::default(), metadata));
    run.set(CUT_OFF);

    run.step(|s| s.open_assignment());

    assert_eq!(run.live.continuation(), FRESH);
    run.assert_replays_to_live();
}

#[test]
fn a_settled_tool_call_keeps_the_count() {
    let turn = assistant_turn(TurnStatus::Streaming, vec![]);
    let mut run = Run::new(Session::with_turns_for_test(vec![turn.clone()]));
    run.set(CUT_OFF);
    let (_, item) = tool_item(ToolItemStatus::Completed, Some("done"));

    let event = SessionEvent::ItemUpserted {
        turn_id: turn.id(),
        after: None,
        item: Box::new(item),
    };
    let next = run.live.update(&event).unwrap();

    assert_eq!(next.continuation(), CUT_OFF);
}

#[test]
fn resending_a_recovered_user_turn_keeps_the_count() {
    let mut run = Run::new(Session::new());
    let id = run.queue_user_turn();
    run.select();
    run.set(CUT_OFF);

    run.step(|s| Ok::<_, ()>(s.recover_submitting_user_turns()));
    run.select();

    assert_eq!(run.live.continuation(), CUT_OFF);
    run.step(|s| s.mark_submitting_user_turns_done(&[id]));
    assert_eq!(run.live.continuation(), CUT_OFF);
    run.assert_replays_to_live();
}

#[test]
fn only_selecting_a_user_turn_lifts_a_stop() {
    let mut run = Run::new(Session::new());
    run.set(Continuation::Stopped);
    run.upsert(&assistant_turn(TurnStatus::Finalized, vec![]));
    run.queue_user_turn();
    assert_eq!(run.live.continuation(), Continuation::Stopped);

    run.select();

    assert_eq!(run.live.continuation(), FRESH);
    run.assert_replays_to_live();
}
