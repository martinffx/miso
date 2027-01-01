use super::*;
use crate::identity::Same;
use crate::types::event::{SessionDraft, SessionEvent, SessionField};

const CUT_OFF: Continuation = Continuation::Allowed { cut_offs: 3 };
pub(super) const FRESH: Continuation = Continuation::Allowed { cut_offs: 0 };

/// A live Session and every event that built it, from its `Created` on.
pub(super) struct Run {
    pub(super) live: Session,
    log: Vec<SessionEvent>,
}

impl Run {
    pub(super) fn new(session: Session) -> Self {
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

    pub(super) fn step<T, E: std::fmt::Debug>(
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

    pub(super) fn set(&mut self, continuation: Continuation) {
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

    pub(super) fn queue_user_turn(&mut self) -> TurnId {
        let id = self.step(|s| s.create_pending_user_turn(UserMessage::new("go")));
        self.step(|s| s.mark_user_turn_ready(id));
        id
    }

    pub(super) fn select(&mut self) {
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
fn a_mode_is_recorded_once_and_never_for_a_root_without_turns() {
    assert!(Session::new().record_mode("plan").events.is_empty());

    let mut run = Run::new(Session::new());
    run.queue_user_turn();
    run.step(|s| Ok::<_, ()>(s.record_mode("plan")));
    run.assert_replays_to_live();

    assert_eq!(run.live.logged_mode(), Some("plan"));
    assert!(run.live.record_mode("plan").events.is_empty());
}

#[test]
fn only_an_open_turn_or_an_unsent_message_is_work_to_continue() {
    let mut run = Run::new(Session::new());
    run.queue_user_turn();
    // With or without a Mode: the loop ends work that recorded none.
    assert!(run.live.has_work_to_continue(false));
    run.step(|s| Ok::<_, ()>(s.record_mode("plan")));
    assert!(run.live.has_work_to_continue(false));

    run.set(Continuation::Stopped);
    assert!(!run.live.has_work_to_continue(false));
    run.set(Continuation::GivenUp);
    assert!(!run.live.has_work_to_continue(false));

    run.set(FRESH);
    run.select();
    run.step(|s| {
        let selected: Vec<_> = s.turns().iter().map(|turn| turn.id()).collect();
        s.mark_submitting_user_turns_done(&selected)
    });
    assert!(!run.live.has_work_to_continue(false));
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
    for continuation in [CUT_OFF, Continuation::Stopped, Continuation::GivenUp] {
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
fn an_opened_assignment_resets_the_count_and_lifts_a_stop() {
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
    for before in [CUT_OFF, Continuation::Stopped, Continuation::GivenUp] {
        let mut run = Run::new(Session::delegated(Default::default(), metadata.clone()));
        run.set(before);

        run.step(|s| s.open_assignment());

        assert_eq!(run.live.continuation(), FRESH, "{before:?}");
        run.assert_replays_to_live();
    }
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
fn a_message_queued_before_a_stop_lifts_it_only_when_it_is_selected() {
    for stop in [Continuation::Stopped, Continuation::GivenUp] {
        let mut run = Run::new(Session::new());
        run.queue_user_turn();
        run.set(stop);
        run.upsert(&assistant_turn(TurnStatus::Finalized, vec![]));
        assert_eq!(run.live.continuation(), stop);

        run.select();

        assert_eq!(run.live.continuation(), FRESH);
        run.assert_replays_to_live();
    }
}

#[test]
fn a_new_user_turn_lifts_a_stop() {
    for stop in [Continuation::Stopped, Continuation::GivenUp] {
        let mut typed = Run::new(Session::new());
        typed.set(stop);
        typed.queue_user_turn();
        assert_eq!(typed.live.continuation(), FRESH);
        typed.assert_replays_to_live();

        let mut command = Run::new(Session::new());
        command.set(stop);
        command.shell_call(ToolItemStatus::Completed);
        assert_eq!(command.live.continuation(), FRESH);
        command.assert_replays_to_live();
    }
}

#[test]
fn a_result_being_sent_lifts_a_stop_and_keeps_the_count() {
    for (before, after) in [
        (Continuation::Stopped, FRESH),
        (Continuation::GivenUp, FRESH),
        (CUT_OFF, CUT_OFF),
    ] {
        let mut run = Run::new(Session::new());
        run.answering();
        run.finalize();
        run.import_result();
        run.set(before);

        run.send_results();

        assert_eq!(run.live.continuation(), after, "{before:?}");
        run.assert_replays_to_live();
    }
}

pub(super) const FIFTH: Continuation = Continuation::Allowed { cut_offs: 4 };

pub(super) fn cut_offs(cut_offs: u32) -> Continuation {
    Continuation::Allowed { cut_offs }
}

impl Run {
    /// The Session as a new process loads it: nothing of an answer that no tool call logged.
    pub(super) fn restart(&mut self) {
        let mut loaded = Session::default();
        for event in &self.log {
            loaded = loaded.fold(event).unwrap();
        }
        loaded.validate_folded().unwrap();
        self.live = loaded;
    }

    pub(super) fn recover(&mut self) -> Vec<SessionEvent> {
        self.restart();
        let events = self.live.recover_cut_off_work().events().to_vec();
        self.step(|s| Ok::<_, ()>(s.recover_cut_off_work()));
        self.live.validate_folded().unwrap();
        self.assert_replays_to_live();
        events
    }

    /// A sent prompt, its call not answered yet.
    pub(super) fn send(&mut self) -> TurnId {
        let id = self.queue_user_turn();
        self.select();
        id
    }

    pub(super) fn accept(&mut self, id: TurnId) {
        self.step(|s| s.mark_submitting_user_turns_done(&[id]));
    }

    pub(super) fn start_answer(&mut self) {
        let delta = self.live.start_assistant_turn().unwrap();
        self.live = self.live.stream(&delta).unwrap();
    }

    /// An answer to a sent prompt, streaming.
    pub(super) fn answering(&mut self) {
        let id = self.send();
        self.accept(id);
        self.start_answer();
    }

    pub(super) fn call(&mut self, name: &str) -> ItemId {
        let key = Uuid::new_v4().to_string();
        let input = if name == "question" {
            QUESTION_INPUT
        } else {
            "{}"
        };
        self.step(|s| s.append_provider_tool_call(key.clone(), key.clone(), name, input))
    }

    pub(super) fn prepare(&mut self, id: ItemId, gated: bool) {
        let mut request = gate_request();
        if !gated {
            request.approval = None;
        }
        self.step(|s| s.prepare_provider_tool(id, request));
    }

    pub(super) fn running(&mut self, name: &str) -> ItemId {
        let id = self.call(name);
        self.prepare(id, false);
        self.step(|s| s.start_provider_tool_item(id));
        id
    }

    pub(super) fn gated(&mut self) -> ItemId {
        let id = self.call("shell");
        self.prepare(id, true);
        id
    }

    pub(super) fn asked(&mut self) -> ItemId {
        let id = self.call("question");
        self.step(|s| s.ask_provider_question(id));
        id
    }

    pub(super) fn finish(&mut self, id: ItemId) {
        let result = crate::types::fixture_tool_result(ToolItemStatus::Completed, "done".into());
        self.step(|s| s.settle_provider_tool(id, result));
    }

    pub(super) fn await_tools(&mut self) {
        self.step(|s| Ok::<_, ()>(s.await_tool_response()));
    }

    pub(super) fn finalize(&mut self) {
        self.step(|s| s.finalize_assistant_turn());
    }

    /// A settled Subagent's result, imported and Pending.
    pub(super) fn import_result(&mut self) {
        let mut child = child_of(&self.live);
        apply_decider(&mut child, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "found".into(),
            })
        })
        .unwrap();
        self.step(|s| Ok::<_, ()>(s.import_child_result(&child)));
    }

    pub(super) fn send_results(&mut self) {
        self.step(|s| Ok::<_, ()>(s.select_child_results()));
    }

    pub(super) fn accept_results(&mut self) {
        self.step(|s| Ok::<_, ()>(s.accept_child_results()));
    }

    pub(super) fn status(&self, id: ItemId) -> ToolItemStatus {
        self.live.tool_item_status(id).unwrap()
    }

    pub(super) fn last_answer(&self) -> &AssistantTurn {
        self.live
            .turns()
            .iter()
            .rev()
            .find_map(|turn| turn.as_assistant())
            .unwrap()
    }

    pub(super) fn user_status(&self, id: TurnId) -> UserTurnStatus {
        self.live.user_turn(id).unwrap().status()
    }

    /// A User Shell Call that settled with `status`, not sent yet.
    pub(super) fn shell_call(&mut self, status: ToolItemStatus) -> TurnId {
        let (turn, _) = self.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));
        let done = crate::types::fixture_tool_result(status, "ok".into());
        self.step(|s| s.settle_user_shell_call(turn, done));
        turn
    }

    pub(super) fn wakes(&self) -> bool {
        self.live.has_work_to_wake([])
    }
}

/// A Subagent of `root`, launched in Code Mode.
pub(super) fn child_of(root: &Session) -> Session {
    let mut child = child_without_mode(root);
    apply_certain_decider(&mut child, |s| s.record_mode("code"));
    child
}

pub(super) fn child_without_mode(root: &Session) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    )
}

pub(super) fn deliveries(session: &Session) -> Vec<ResultDeliveryState> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().delivery),
            _ => None,
        })
        .collect()
}

#[test]
fn an_idle_session_yields_no_events() {
    let mut run = Run::new(Session::new());
    assert!(run.recover().is_empty());
    assert!(!run.wakes());

    run.answering();
    run.finalize();
    run.import_result();

    assert!(run.recover().is_empty());
    assert!(!run.wakes());
}

#[test]
fn a_sent_prompt_with_no_answer_is_ready_again_accepted_or_not() {
    for accepted in [false, true] {
        let mut run = Run::new(Session::new());
        let id = run.send();
        if accepted {
            run.accept(id);
        }
        run.restart();
        assert!(run.wakes());

        run.recover();

        assert_eq!(run.user_status(id), UserTurnStatus::Ready);
        assert_eq!(run.live.continuation(), cut_offs(1));
        assert!(run.wakes());
    }
}

#[test]
fn an_answered_prompt_is_not_sent_again() {
    let mut run = Run::new(Session::new());
    let id = run.send();
    run.accept(id);
    run.start_answer();
    run.finalize();
    run.queue_user_turn();

    assert!(run.recover().is_empty());

    assert_eq!(run.user_status(id), UserTurnStatus::Done);
}

#[test]
fn a_queued_follow_up_wakes_and_counts_no_cut_off() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.finalize();
    let queued = run.queue_user_turn();

    assert!(run.recover().is_empty());

    assert_eq!(run.user_status(queued), UserTurnStatus::Ready);
    assert!(run.wakes());
}

#[test]
fn a_fresh_assignment_starts_again() {
    let mut run = Run::new(child_of(&Session::new()));
    assert!(run.wakes());

    run.recover();

    assert!(run.live.has_fresh_child_assignment());
    assert_eq!(run.live.continuation(), cut_offs(1));
}

#[test]
fn a_first_assignment_holding_only_a_recorded_command_starts_again() {
    let mut run = Run::new(child_of(&Session::new()));
    let turn = run.shell_call(ToolItemStatus::Completed);
    run.restart();
    assert!(run.wakes());

    run.recover();

    assert_eq!(run.user_status(turn), UserTurnStatus::Ready);
    assert_eq!(run.live.continuation(), cut_offs(1));
    assert!(run.wakes());

    run.recover();
    assert_eq!(run.user_status(turn), UserTurnStatus::Ready);
    assert_eq!(run.live.continuation(), cut_offs(2));
}

#[test]
fn a_command_running_during_a_first_answer_is_interrupted_and_the_assignment_starts_again() {
    let mut run = Run::new(child_of(&Session::new()));
    run.start_answer();
    let (turn, item) = run.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));

    run.recover();

    assert_eq!(run.status(item), ToolItemStatus::Interrupted);
    assert_eq!(run.user_status(turn), UserTurnStatus::Ready);
    assert_eq!(run.live.continuation(), cut_offs(1));
}

#[test]
fn a_ready_first_message_leaves_recorded_commands_to_ride_along() {
    let mut run = Run::new(child_of(&Session::new()));
    let command = run.shell_call(ToolItemStatus::Completed);
    let message = run.queue_user_turn();

    run.recover();

    assert_eq!(run.user_status(command), UserTurnStatus::Recorded);
    assert_eq!(run.user_status(message), UserTurnStatus::Ready);
    assert_eq!(run.live.continuation(), cut_offs(1));
}

#[test]
fn a_first_assignment_with_a_command_is_given_up_with_an_empty_turn_behind_it() {
    let mut run = Run::new(child_of(&Session::new()));
    let turn = run.shell_call(ToolItemStatus::Completed);
    run.set(FIFTH);

    run.recover();

    assert_eq!(run.user_status(turn), UserTurnStatus::Recorded);
    assert!(run.live.turns().last().unwrap().as_assistant().is_some());
    assert_eq!(run.live.continuation(), Continuation::GivenUp);
    assert!(!run.wakes());
}

#[test]
fn a_cut_off_streaming_turn_keeps_results_cancels_unstarted_calls_and_continues() {
    let mut run = Run::new(Session::new());
    run.answering();
    let done = run.running("shell");
    run.finish(done);
    let read = run.running("read");
    let skill = run.running("skill");
    let shell = run.running("shell");
    let unprepared = run.call("read");
    let waiting = run.gated();
    let question = run.asked();
    assert!(run.wakes());

    run.recover();

    assert_eq!(run.status(done), ToolItemStatus::Completed);
    assert_eq!(run.status(read), ToolItemStatus::Pending);
    assert_eq!(run.status(skill), ToolItemStatus::Pending);
    assert_eq!(run.status(shell), ToolItemStatus::Interrupted);
    assert_eq!(run.status(unprepared), ToolItemStatus::Cancelled);
    assert_eq!(run.status(waiting), ToolItemStatus::Cancelled);
    assert_eq!(run.status(question), ToolItemStatus::Running);
    assert_eq!(run.last_answer().status(), TurnStatus::AwaitingToolResponse);
    assert_eq!(run.live.continuation(), cut_offs(1));
}

#[test]
fn a_running_read_or_skill_is_pending_again_and_any_other_call_is_interrupted() {
    for (name, expected) in [
        ("read", ToolItemStatus::Pending),
        ("skill", ToolItemStatus::Pending),
        ("shell", ToolItemStatus::Interrupted),
        ("write", ToolItemStatus::Interrupted),
        ("edit", ToolItemStatus::Interrupted),
        ("mcp__server__tool", ToolItemStatus::Interrupted),
    ] {
        let mut run = Run::new(Session::new());
        run.answering();
        let call = run.running(name);
        run.await_tools();

        run.recover();

        assert_eq!(run.status(call), expected, "{name}");
        assert_eq!(run.last_answer().status(), TurnStatus::AwaitingToolResponse);
        assert_eq!(run.live.continuation(), cut_offs(1));
        assert!(run.wakes());
    }
}

#[test]
fn unstarted_calls_of_a_waiting_turn_are_pending_again_without_approval() {
    let mut run = Run::new(Session::new());
    run.answering();
    let prepared = run.call("read");
    run.prepare(prepared, false);
    let waiting = run.gated();
    let reviewing = run.gated();
    run.step(|s| s.begin_review(reviewing));
    let approved = run.gated();
    run.step(|s| s.approve_provider_tool(approved, Approver::Manual { note: None }));
    run.await_tools();

    run.recover();

    for id in [prepared, waiting, reviewing, approved] {
        let tool = run.live.provider_tool_item(id).unwrap();
        assert_eq!(tool.status(), ToolItemStatus::Pending);
        assert_eq!(tool.approval(), None);
        assert_eq!(tool.approver(), None);
        assert_eq!(tool.canonical_arguments(), None);
    }
    assert_eq!(run.live.continuation(), cut_offs(1));
}

#[test]
fn asked_questions_and_plan_reviews_stay_open_and_add_no_cut_off() {
    let mut run = Run::new(Session::new());
    run.answering();
    let question = run.asked();
    let plan = run.call("plan");
    run.step(|s| {
        s.request_plan_review(PlanReview {
            tool_item_id: plan,
            review_id: Uuid::new_v4(),
            path: "plan.md".into(),
            markdown: "Plan".into(),
        })
    });
    run.await_tools();

    assert!(!run.wakes());
    assert!(run.recover().is_empty());
    assert!(run.recover().is_empty());

    assert_eq!(run.status(question), ToolItemStatus::Running);
    assert_eq!(run.live.plan_review().unwrap().tool_item_id, plan);
    assert!(!run.wakes());
}

#[test]
fn recovering_a_parked_turn_again_adds_no_cut_off() {
    let mut run = Run::new(Session::new());
    run.answering();
    let waiting = run.gated();
    run.asked();
    run.await_tools();
    assert!(!run.wakes());

    for _ in 0..6 {
        run.recover();
        assert_eq!(run.live.continuation(), FRESH);
        assert_eq!(run.status(waiting), ToolItemStatus::Pending);
        // The gate asks again.
        run.prepare(waiting, true);
    }
}

#[test]
fn a_turn_with_every_result_in_continues_and_counts_each_cut_off() {
    let mut run = Run::new(Session::new());
    run.answering();
    let call = run.running("shell");
    run.finish(call);
    run.await_tools();

    run.recover();
    run.recover();

    assert_eq!(run.live.continuation(), cut_offs(2));
    assert!(run.live.has_assistant_continuation_ready());
}

#[test]
fn running_reasoning_of_a_continuing_turn_is_completed() {
    let mut run = Run::new(Session::new());
    run.answering();
    let delta = run.live.start_reasoning_delta(None).unwrap();
    run.live = run.live.stream(&delta).unwrap();
    run.running("read");

    run.recover();

    assert!(run.last_answer().items().iter().any(|item| matches!(
        &**item,
        Item::Reasoning(r) if r.status() == ReasoningItemStatus::Completed
    )));
}

#[test]
fn a_running_user_shell_call_is_interrupted_and_recorded() {
    let mut run = Run::new(Session::new());
    let (turn, item) = run.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));
    assert!(!run.wakes());

    run.recover();

    assert_eq!(run.status(item), ToolItemStatus::Interrupted);
    assert_eq!(run.user_status(turn), UserTurnStatus::Recorded);
    assert_eq!(run.live.continuation(), FRESH);
    assert!(!run.wakes());
}

#[test]
fn a_sent_user_shell_call_alone_is_ready_again_when_unanswered() {
    for accepted in [false, true] {
        let mut run = Run::new(Session::new());
        let turn = run.shell_call(ToolItemStatus::Completed);
        run.select();
        if accepted {
            run.accept(turn);
        }
        run.restart();
        assert!(run.wakes());

        run.recover();

        assert_eq!(run.user_status(turn), UserTurnStatus::Ready);
        assert_eq!(run.live.continuation(), cut_offs(1));
        assert!(run.wakes());
    }
}

#[test]
fn the_fifth_cut_off_of_a_begun_answer_ends_the_turn_and_stops() {
    let mut run = Run::new(Session::new());
    run.answering();
    let read = run.running("read");
    run.await_tools();
    run.set(FIFTH);
    let queued = run.queue_user_turn();
    // Queuing reset the count.
    run.set(FIFTH);

    run.recover();

    assert_eq!(run.status(read), ToolItemStatus::Interrupted);
    assert_eq!(
        run.last_answer().interrupt_cause(),
        Some(InterruptCause::Restart)
    );
    assert_eq!(run.live.continuation(), Continuation::GivenUp);
    assert_eq!(run.user_status(queued), UserTurnStatus::Ready);
    assert!(!run.wakes());
    assert!(run.recover().is_empty());
}

#[test]
fn the_fifth_cut_off_with_no_answer_logs_an_empty_turn_behind_what_was_sent() {
    for accepted in [false, true] {
        let mut run = Run::new(Session::new());
        run.import_result();
        let id = run.send();
        run.send_results();
        if accepted {
            run.accept_results();
            run.accept(id);
        }
        run.set(FIFTH);
        let queued = run.queue_user_turn();
        run.set(FIFTH);

        run.recover();

        assert_eq!(run.user_status(id), UserTurnStatus::Done);
        assert_eq!(deliveries(&run.live), [ResultDeliveryState::Accepted]);
        let turns = run.live.turns();
        let answer = turns[turns.len() - 2].as_assistant().unwrap();
        assert!(answer.items().is_empty());
        assert_eq!(answer.interrupt_cause(), Some(InterruptCause::Restart));
        assert_eq!(run.user_status(queued), UserTurnStatus::Ready);
        assert_eq!(run.live.continuation(), Continuation::GivenUp);
        assert!(!run.wakes());
        assert!(run.recover().is_empty());
    }
}

#[test]
fn a_fresh_assignment_is_given_up_on_the_fifth_cut_off() {
    let mut run = Run::new(child_of(&Session::new()));
    run.set(FIFTH);

    run.recover();

    assert!(!run.live.has_fresh_child_assignment());
    assert_eq!(run.live.continuation(), Continuation::GivenUp);
    assert!(!run.wakes());
}

#[test]
fn results_sent_with_no_answer_stay_submitting_and_count_each_cut_off() {
    for accepted in [false, true] {
        let mut run = Run::new(Session::new());
        run.answering();
        run.finalize();
        run.import_result();
        run.send_results();
        if accepted {
            run.accept_results();
        }
        run.restart();
        assert!(run.wakes());

        run.recover();

        assert_eq!(deliveries(&run.live), [ResultDeliveryState::Submitting]);
        assert_eq!(run.live.continuation(), cut_offs(1));
        assert!(run.wakes());

        // Cut off again before the resend: nothing to change but the count.
        assert_eq!(run.recover().len(), 1);
        assert_eq!(run.live.continuation(), cut_offs(2));

        run.send_results();
        run.accept_results();
        run.start_answer();
        run.finalize();
        assert!(!run.wakes());
    }
}

#[test]
fn results_cut_off_again_and_again_are_given_up_on_the_fifth_time() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.finalize();
    run.import_result();
    run.send_results();

    for count in 1..5 {
        run.recover();
        assert_eq!(run.live.continuation(), cut_offs(count));
    }
    run.recover();

    assert_eq!(deliveries(&run.live), [ResultDeliveryState::Accepted]);
    assert_eq!(run.live.continuation(), Continuation::GivenUp);
    assert!(!run.wakes());
    assert!(run.recover().is_empty());
}

#[test]
fn results_that_only_wait_are_not_a_resend() {
    let mut run = Run::new(Session::new());
    run.answering();
    let call = run.running("shell");
    run.finish(call);
    run.await_tools();
    run.recover();
    // Arrived while the turn continues: the next call takes it.
    run.import_result();

    run.step(|s| Ok::<_, ()>(s.resume_assistant_continuation()));
    run.finalize();

    assert_eq!(deliveries(&run.live), [ResultDeliveryState::Pending]);
    assert!(!run.wakes());
}

#[test]
fn results_left_pending_are_only_waiting() {
    // A send that failed before the model accepted it leaves its result Pending.
    let mut run = Run::new(Session::new());
    run.answering();
    run.finalize();
    run.import_result();
    run.send_results();
    run.step(|s| Ok::<_, ()>(s.revert_child_results()));

    assert!(run.recover().is_empty());
    assert!(!run.wakes());
}

#[test]
fn results_behind_a_parked_turn_wait() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.asked();
    run.await_tools();
    run.set(cut_offs(1));
    run.import_result();

    run.recover();

    assert_eq!(deliveries(&run.live), [ResultDeliveryState::Pending]);
    assert!(!run.wakes());
}
