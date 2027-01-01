use super::*;
use crate::types::apply_certain_decider;
use crate::types::event::{SessionEvent, SessionField};

fn child(parent: &Session, outcome: RunOutcome) -> Session {
    child_with(parent, None, Some(outcome))
}

fn child_with(parent: &Session, color: Option<AgentColor>, outcome: Option<RunOutcome>) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent.id(),
            "spawn-1".into(),
            "general".into(),
            color,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        )
        .with_outcome(outcome),
    )
}

#[test]
fn identity_color_survives_import_and_legacy_records_default_to_automatic() {
    let mut parent = Session::new();
    let child = child_with(
        &parent,
        Some(AgentColor::Purple),
        Some(RunOutcome::Completed {
            response: "Full answer\nwith all details".into(),
        }),
    );
    let encoded = serde_json::to_value(&child).unwrap();
    assert_eq!(encoded["kind"]["Delegated"]["color"], "purple");
    let restored = Session::from_value_for_test(encoded).unwrap();
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&restored)));
    let encoded = serde_json::to_value(&parent).unwrap();
    let restored = Session::from_value_for_test(encoded).unwrap();
    let Turn::DelegatedResult(turn) = &*restored.turns[0] else {
        panic!()
    };
    assert_eq!(turn.attribution().color, Some(AgentColor::Purple));
    assert_eq!(
        turn.attribution().outcome.response(),
        "Full answer\nwith all details"
    );

    let mut delegation = serde_json::to_value(child.delegation().unwrap()).unwrap();
    delegation.as_object_mut().unwrap().remove("color");
    let legacy: DelegationMetadata = serde_json::from_value(delegation).unwrap();
    assert_eq!(legacy.color, None);
    let mut attribution = serde_json::to_value(turn.attribution()).unwrap();
    attribution.as_object_mut().unwrap().remove("color");
    let legacy: ResultAttribution = serde_json::from_value(attribution).unwrap();
    assert_eq!(legacy.color, None);
    assert!(serde_json::to_value(legacy).unwrap().get("color").is_none());
}

#[test]
fn acp_restart_keeps_an_unsent_result_and_leaves_an_uncertain_one_for_inspection() {
    let mut parent = Session::new();
    super::apply_decider(&mut parent, |s| {
        s.bind_acp(
            crate::config::ProviderId::new("script").unwrap(),
            "conversation".to_string().try_into().unwrap(),
        )
    })
    .unwrap();
    let first = child(
        &parent,
        RunOutcome::Completed {
            response: "uncertain".into(),
        },
    );
    let next = child(
        &parent,
        RunOutcome::Completed {
            response: "safe".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&first));
    apply_certain_decider(&mut parent, Session::select_child_results);
    apply_certain_decider(&mut parent, |s| s.import_child_result(&next));
    for _ in 0..2 {
        apply_certain_decider(&mut parent, Session::recover_cut_off_work);
        assert!(parent.last_turn_interrupted());
        assert_eq!(parent.turns().len(), 3);
        assert!(!parent.has_submitting_child_results());
        assert!(parent.has_pending_child_results());
        assert!(!apply_certain_decider(&mut parent, |s| s.import_child_result(&first)));
        assert!(!apply_certain_decider(&mut parent, |s| s.import_child_result(&next)));
        parent = Session::from_value_for_test(serde_json::to_value(&parent).unwrap()).unwrap();
    }
    apply_certain_decider(&mut parent, Session::select_child_results);
    let deliveries: Vec<_> = parent
        .turns()
        .iter()
        .filter_map(|turn| {
            turn.as_delegated_result()
                .map(|t| (t.attribution().child_session_id, t.attribution().delivery))
        })
        .collect();
    assert_eq!(
        deliveries,
        [
            (first.id(), ResultDeliveryState::Interrupted),
            (next.id(), ResultDeliveryState::Submitting)
        ]
    );
}

#[test]
fn child_delivery_selects_only_pending_and_accepts_only_selected() {
    let mut parent = Session::new();
    let first = child(
        &parent,
        RunOutcome::Completed {
            response: "first".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&first));
    assert!(parent.has_pending_child_results());
    apply_certain_decider(&mut parent, |s| s.select_child_results());
    let second = child(
        &parent,
        RunOutcome::Completed {
            response: "second".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&second));
    assert!(apply_certain_decider(
        &mut parent,
        Session::accept_child_results
    ));
    let deliveries: Vec<_> = parent
        .turns()
        .iter()
        .map(|turn| &**turn)
        .filter_map(|t| match t {
            Turn::DelegatedResult(t) => Some(t.attribution().delivery),
            _ => None,
        })
        .collect();
    assert_eq!(
        deliveries,
        [ResultDeliveryState::Accepted, ResultDeliveryState::Pending]
    );
    apply_certain_decider(&mut parent, |s| s.select_child_results());
    apply_certain_decider(&mut parent, Session::revert_child_results);
    assert!(parent.has_pending_child_results());
    assert!(!parent.has_submitting_child_results());
}

#[test]
fn a_pending_result_with_a_later_turn_moves_behind_it_when_selected() {
    let mut parent = Session::new();
    let cancelled = child(
        &parent,
        RunOutcome::Cancelled {
            incomplete_response: "partial".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&cancelled));
    // A turn answered around the result, which an old log can hold: the model never saw it.
    apply_certain_decider(&mut parent, |s| s.select_child_results());
    apply_start_assistant_turn(&mut parent).unwrap();
    apply_response_text(&mut parent, "later reply").unwrap();
    apply_decider(&mut parent, |s| s.finalize_assistant_turn()).unwrap();
    apply_certain_decider(&mut parent, Session::revert_child_results);
    assert_eq!(parent.turns().len(), 2);
    assert!(matches!(&*parent.turns()[0], Turn::DelegatedResult(_)));

    // Now the result becomes visible. It must be appended after the turn the
    // model already replied to, not spliced back into its original position.
    apply_certain_decider(&mut parent, |s| s.select_child_results());
    assert_eq!(parent.turns().len(), 2);
    assert!(matches!(&*parent.turns()[0], Turn::Assistant(_)));
    let Turn::DelegatedResult(result_turn) = &*parent.turns()[1] else {
        panic!("expected the child result turn last");
    };
    assert_eq!(
        result_turn.attribution().delivery,
        ResultDeliveryState::Submitting
    );
}

#[test]
fn delegation_metadata_and_delivery_round_trip() {
    for outcome in [
        RunOutcome::Completed {
            response: "I could not solve this".into(),
        },
        RunOutcome::Failed {
            error: "provider disconnected".into(),
            incomplete_response: "Partial answer".into(),
        },
        RunOutcome::Cancelled {
            incomplete_response: "Partial answer".into(),
        },
        RunOutcome::Interrupted {
            incomplete_response: "Partial answer".into(),
        },
    ] {
        let mut parent = Session::new();
        let child = child(&parent, outcome.clone());
        let decoded = Session::from_json_for_test(&serde_json::to_string(&child).unwrap()).unwrap();
        assert_eq!(decoded, child);
        assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&child)));
        for delivery in [
            ResultDeliveryState::Pending,
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Accepted,
            ResultDeliveryState::Interrupted,
        ] {
            let Turn::DelegatedResult(turn) = Arc::make_mut(&mut parent.turns[0]) else {
                panic!()
            };
            turn.set_delivery_for_test(delivery);
            assert_eq!(turn.attribution().outcome, outcome);
            let decoded =
                Session::from_json_for_test(&serde_json::to_string(&parent).unwrap()).unwrap();
            assert_eq!(decoded, parent);
            parent.assert_round_trips_for_test();
        }
    }
}

#[test]
fn root_sessions_and_locally_authored_turns_have_no_metadata() {
    let mut session = Session::new();
    apply_start_assistant_turn(&mut session).unwrap();
    let value = serde_json::to_value(&session).unwrap();
    assert_eq!(value["kind"], serde_json::json!({ "Root": {} }));
    assert!(value["turns"][0]["Assistant"].get("attribution").is_none());
    let decoded = Session::from_value_for_test(value).unwrap();
    assert!(decoded.delegation().is_none());
    assert!(decoded.has_active_assistant_turn());
}

#[test]
fn child_results_deduplicate_and_preserve_parent_ownership() {
    let mut parent = Session::new();
    let child = child(
        &parent,
        RunOutcome::Completed {
            response: "Unable to answer".into(),
        },
    );
    assert!(!apply_certain_decider(&mut Session::new(), |s| s.import_child_result(&child)));
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&child)));
    assert!(!apply_certain_decider(&mut parent, |s| s.import_child_result(&child)));
    assert_eq!(parent.turns.len(), 1);
    let Turn::DelegatedResult(turn) = &*parent.turns[0] else {
        panic!()
    };
    assert_eq!(turn.attribution().outcome.response(), "Unable to answer");
    assert!(!turn.attribution().outcome.is_incomplete());
}

#[test]
fn imported_results_never_become_active_continuations_or_interruption_targets() {
    // A DelegatedResult turn carries no status field at all, so unlike the
    // old attributed-AssistantTurn representation there is no way to force
    // it into Streaming/AwaitingToolResponse/Interrupted — the compiler
    // rules it out by construction. This just confirms the session-level
    // invariants still hold for a freshly imported result.
    let mut parent = Session::new();
    let child = child(
        &parent,
        RunOutcome::Cancelled {
            incomplete_response: "partial".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&child));
    assert!(matches!(*parent.turns[0], Turn::DelegatedResult(_)));
    let before = parent.clone();
    assert!(!parent.has_active_assistant_turn());
    assert!(!parent.has_assistant_continuation_ready());
    assert!(!parent.is_in_flight());
    assert!(!parent.last_turn_interrupted());
    assert!(!apply_certain_decider(&mut parent, |s| s.resume_assistant_continuation()));
    apply_certain_decider(&mut parent, |s| {
        s.interrupt_assistant_turn(Default::default())
    });
    assert_eq!(parent, before);
}

#[test]
fn unfinished_children_are_not_imported() {
    let mut parent = Session::new();
    let child = child_with(&parent, None, None);
    let decoded = Session::from_json_for_test(&serde_json::to_string(&child).unwrap()).unwrap();
    assert_eq!(decoded, child);
    assert!(!apply_certain_decider(&mut parent, |s| s.import_child_result(&child)));
    assert!(parent.turns().is_empty());
}

#[test]
fn imported_result_does_not_hide_or_interrupt_local_work() {
    let mut parent = Session::new();
    apply_start_assistant_turn(&mut parent).unwrap();
    apply_response_text(&mut parent, "root").unwrap();
    apply_certain_decider(&mut parent, |s| s.await_tool_response());
    let child = child(
        &parent,
        RunOutcome::Failed {
            error: "network".into(),
            incomplete_response: "partial".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&child));
    assert!(parent.has_assistant_continuation_ready());
    assert!(apply_certain_decider(&mut parent, |s| s.resume_assistant_continuation()));
    apply_response_text(&mut parent, " response").unwrap();
    apply_certain_decider(&mut parent, |s| {
        s.interrupt_assistant_turn(Default::default())
    });
    let Turn::Assistant(local) = &*parent.turns[0] else {
        panic!()
    };
    assert_eq!(local.response_text(), "root response");
    assert_eq!(local.status(), TurnStatus::Interrupted);
    let Turn::DelegatedResult(imported) = &*parent.turns[1] else {
        panic!()
    };
    assert_eq!(imported.attribution().outcome.response(), "partial");
    assert!(imported.attribution().outcome.is_incomplete());
}

fn parked_on_shell_approval(session: &mut Session) {
    apply_start_assistant_turn(session).unwrap();
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(session, |s| {
        s.prepare_provider_tool(
            id,
            crate::tool::GateRequest {
                arguments: serde_json::json!({"command": "pwd"}),
                approval: Some(crate::tool::ApprovalRequest {
                    subject: crate::tool::ApprovalSubject::Other,
                    title: "Run shell command".into(),
                    details: serde_json::json!({}),
                }),
                exclusive_resource: None,
            },
        )
    })
    .unwrap();
    apply_certain_decider(session, |s| s.await_tool_response());
}

#[test]
fn a_delegated_result_being_submitted_is_executing_and_a_pending_one_is_not() {
    let mut parent = Session::new();
    let finished = child(
        &parent,
        RunOutcome::Completed {
            response: "answer".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&finished));
    assert!(!parent.is_executing());

    let Turn::DelegatedResult(turn) = Arc::make_mut(&mut parent.turns[0]) else {
        panic!()
    };
    turn.set_delivery_for_test(ResultDeliveryState::Submitting);

    assert!(parent.is_executing());
}

#[test]
fn an_unsettled_child_holds_its_parent_unless_it_is_parked() {
    use crate::types::{ExternalPermission, LiveChange};

    let parent = Session::new();

    // Its turns have all ended, but it has not settled: its answer is still to be delivered.
    let mut ended = child_with(&parent, None, None);
    apply_start_assistant_turn(&mut ended).unwrap();
    apply_response_text(&mut ended, "done").unwrap();
    apply_certain_decider(&mut ended, |s| s.finalize_assistant_turn().unwrap());
    assert!(ended.holds_root_open());

    let mut parked = child_with(&parent, None, None);
    parked_on_shell_approval(&mut parked);
    assert!(!parked.holds_root_open());

    // An ACP agent parks on its own permission request, until it is answered.
    let mut external = child_with(&parent, None, None);
    apply_start_assistant_turn(&mut external).unwrap();
    let waiting = external.apply_live(&LiveChange::ExternalPermissions(Arc::new(vec![
        ExternalPermission {
            id: uuid::Uuid::new_v4(),
            call_id: "call".into(),
            title: "Run".into(),
            options: Vec::new(),
        },
    ])));
    assert!(!waiting.holds_root_open());
    assert!(
        waiting
            .apply_live(&LiveChange::ExternalPermissions(Default::default()))
            .holds_root_open()
    );

    let settled = child(
        &parent,
        RunOutcome::Completed {
            response: "answer".into(),
        },
    );
    assert!(!settled.holds_root_open());
}

fn model() -> crate::config::ModelId {
    "openai/gpt-a".parse().unwrap()
}

fn call(input: u64, output: u64) -> CallUsage {
    CallUsage {
        tokens: crate::provider::types::TokenCounts {
            input,
            cached: 0,
            output,
        },
        cost: CallCost::Billed(crate::provider::types::MicroUsd(input * 10)),
        context: ContextFill {
            used: input,
            window: None,
        },
    }
}

/// One Assignment's work: some usage, then a Completed outcome.
fn work_and_settle(child: &mut Session, usage: CallUsage, response: &str) {
    apply_certain_decider(child, |s| s.record_usage(&model(), usage));
    apply_decider(child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: response.into(),
        })
    })
    .unwrap();
}

fn results(parent: &Session) -> Vec<(u32, String)> {
    parent
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some((
                result.attribution().assignment_number,
                result.attribution().outcome.response().to_string(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn two_assignments_give_two_delegated_results_with_usage_counted_once() {
    let mut parent = Session::new();
    let mut subagent = child_with(&parent, None, None);

    work_and_settle(&mut subagent, call(100, 10), "first");
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent)));
    assert_eq!(parent.usage().tokens.input, 100);

    apply_decider(&mut subagent, |s| s.open_assignment()).unwrap();
    assert_eq!(subagent.delegation().unwrap().assignment_number(), 1);
    assert!(subagent.delegation().unwrap().outcome().is_none());
    work_and_settle(&mut subagent, call(50, 5), "second");
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent)));

    assert_eq!(
        results(&parent),
        [(0, "first".to_string()), (1, "second".to_string())]
    );
    assert_eq!(parent.usage().tokens.input, 150);
    assert_eq!(parent.usage().tokens.output, 15);
    assert_eq!(
        parent.usage().cost,
        crate::provider::types::MicroUsd(1_500),
        "each Assignment's cost is absorbed once, not the running total again"
    );
}

#[test]
fn importing_the_same_assignment_twice_does_nothing() {
    let mut parent = Session::new();
    let mut subagent = child_with(&parent, None, None);
    work_and_settle(&mut subagent, call(100, 10), "first");
    apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent));
    apply_decider(&mut subagent, |s| s.open_assignment()).unwrap();
    work_and_settle(&mut subagent, call(50, 5), "second");
    apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent));
    let imported = parent.clone();

    let again = parent.import_child_result(&subagent);

    assert!(!again.value);
    assert!(again.events.is_empty());
    assert!(!apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent)));
    assert_eq!(parent, imported);
}

#[test]
fn a_subagent_with_an_open_assignment_imports_nothing_new() {
    let mut parent = Session::new();
    let mut subagent = child_with(&parent, None, None);
    work_and_settle(&mut subagent, call(100, 10), "first");
    apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent));
    apply_decider(&mut subagent, |s| s.open_assignment()).unwrap();
    apply_certain_decider(&mut subagent, |s| s.record_usage(&model(), call(50, 5)));

    assert!(!apply_certain_decider(&mut parent, |s| s.import_child_result(&subagent)));
    assert_eq!(results(&parent), [(0, "first".to_string())]);
    assert_eq!(parent.usage().tokens.input, 100);
}

#[test]
fn opening_an_assignment_while_one_is_open_is_refused() {
    let parent = Session::new();
    let mut open = child_with(&parent, None, None);
    let before = open.clone();

    assert_eq!(open.open_assignment().unwrap_err(), OpenError::AlreadyOpen);
    assert!(apply_decider(&mut open, |s| s.open_assignment()).is_err());
    assert_eq!(open, before);

    let mut settled = child(
        &parent,
        RunOutcome::Completed {
            response: "x".into(),
        },
    );
    apply_decider(&mut settled, |s| s.open_assignment()).unwrap();
    assert_eq!(
        settled.open_assignment().unwrap_err(),
        OpenError::AlreadyOpen,
        "the Assignment it just opened is open"
    );
    assert_eq!(
        parent.open_assignment().unwrap_err(),
        OpenError::NotDelegated
    );
}

#[test]
fn an_opened_assignment_can_settle_once_and_its_event_replays() {
    let parent = Session::new();
    let mut subagent = child(
        &parent,
        RunOutcome::Completed {
            response: "x".into(),
        },
    );
    let decided = subagent.open_assignment().unwrap();
    let event = decided.events[0].clone();
    assert_eq!(
        serde_json::from_str::<super::event::SessionEvent>(&serde_json::to_string(&event).unwrap())
            .unwrap(),
        event
    );

    let replayed = subagent.update(&event).unwrap();
    apply_decider(&mut subagent, |s| s.open_assignment()).unwrap();
    assert_eq!(replayed, subagent);
    let reopened = subagent.delegation().unwrap();
    assert!(!reopened.is_settled());
    assert_eq!(reopened.start().number, 1);
    work_and_settle(&mut subagent, call(1, 1), "again");
    assert!(
        apply_decider(&mut subagent, |s| s.settle_delegation(
            RunOutcome::Completed {
                response: "twice".into()
            }
        ))
        .is_err()
    );
}

#[test]
fn a_log_saved_before_this_change_opens_as_assignment_zero() {
    let parent = Session::new();
    let settled = child(
        &parent,
        RunOutcome::Completed {
            response: "x".into(),
        },
    );
    for (outcome, is_settled) in [
        (serde_json::Value::Null, false),
        (
            serde_json::to_value(settled.delegation().unwrap().outcome()).unwrap(),
            true,
        ),
    ] {
        let mut stored = serde_json::to_value(settled.delegation().unwrap()).unwrap();
        let fields = stored.as_object_mut().unwrap();
        fields.remove("assignment_number");
        fields.remove("usage_at_start");
        fields.insert("outcome".into(), outcome);

        let metadata: DelegationMetadata = serde_json::from_value(stored.clone()).unwrap();

        assert_eq!(metadata.assignment_number(), 0);
        assert_eq!(metadata.is_settled(), is_settled);
        assert!(metadata.start().usage.is_empty());
        assert_eq!(
            serde_json::to_value(&metadata).unwrap(),
            stored,
            "Assignment 0 is written in the shape older logs have"
        );
    }
}

#[test]
fn a_later_assignment_keeps_its_number_and_baseline_in_the_stored_shape() {
    let mut parent = Session::new();
    let mut subagent = child_with(&parent, None, None);
    work_and_settle(&mut subagent, call(100, 10), "first");
    apply_decider(&mut subagent, |s| s.open_assignment()).unwrap();
    work_and_settle(&mut subagent, call(50, 5), "second");

    let restored = Session::from_value_for_test(serde_json::to_value(&subagent).unwrap()).unwrap();

    assert_eq!(restored.delegation(), subagent.delegation());
    assert_eq!(restored.delegation().unwrap().assignment_number(), 1);
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&restored)));
    assert_eq!(
        parent.usage().tokens.input,
        50,
        "only the usage since the Assignment began"
    );
}

/// Logs hold these names, so a rename would silently read every Assignment as the first.
#[test]
fn a_later_assignment_is_read_by_its_stored_names() {
    let metadata: DelegationMetadata = serde_json::from_value(serde_json::json!({
        "delegating_session_id": "00000000-0000-0000-0000-000000000000",
        "spawn_tool_call_id": "spawn-1",
        "definition": "general",
        "assignment": {"provenance": "DelegatingAssistant", "text": "Inspect"},
        "label": "Inspection",
        "outcome": null,
        "assignment_number": 4,
        "usage_at_start": {
            "tokens": {"input": 100, "cached": 0, "output": 10},
            "cost": 7,
            "cost_incomplete": false,
            "last_call": null
        },
        "assistant_turns_at_start": 3
    }))
    .unwrap();
    assert!(!metadata.is_settled(), "{metadata:?}");
    let start = metadata.start();
    assert_eq!((start.number, start.assistant_turns), (4, 3));
    assert_eq!((start.usage.tokens.input, start.usage.cost.0), (100, 7));

    let opened = serde_json::json!({"type": "SessionSet", "AssignmentOpened": null});
    assert_eq!(
        serde_json::from_value::<SessionEvent>(opened).unwrap(),
        SessionEvent::SessionSet(SessionField::AssignmentOpened)
    );
}

#[test]
fn a_result_saved_before_this_change_is_assignment_zero() {
    let mut parent = Session::new();
    let settled = child(
        &parent,
        RunOutcome::Completed {
            response: "x".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&settled));
    let mut stored = serde_json::to_value(&parent).unwrap();
    let attribution = &mut stored["turns"][0]["DelegatedResult"]["attribution"];
    assert!(
        attribution.get("assignment_number").is_none(),
        "Assignment 0 is not written"
    );

    let restored = Session::from_value_for_test(stored).unwrap();

    assert_eq!(results(&restored), [(0, "x".to_string())]);
}

/// A call whose cost the Provider did not report, so the Session's cost is incomplete.
fn unpriced(input: u64) -> CallUsage {
    CallUsage {
        cost: CallCost::Unknown,
        ..call(input, 1)
    }
}

/// A Subagent whose first Assignment worked with `first` and whose second worked with `second`,
/// and a copy of its root that imports only the second.
fn second_assignment_imported_alone(first: CallUsage, second: CallUsage) -> Session {
    let parent = Session::new();
    let mut later = parent.clone();
    let mut subagent = child_with(&parent, None, None);
    work_and_settle(&mut subagent, first, "first");
    apply_decider(&mut subagent, |s| s.open_assignment()).unwrap();
    work_and_settle(&mut subagent, second, "second");
    assert!(apply_certain_decider(&mut later, |s| s.import_child_result(&subagent)));
    later
}

#[test]
fn a_cost_flagged_incomplete_before_an_assignment_is_not_counted_again() {
    let imported = second_assignment_imported_alone(unpriced(100), call(50, 5));

    assert!(!imported.usage().cost_incomplete);
    assert_eq!(imported.usage().tokens.input, 50);
}

#[test]
fn a_cost_flagged_incomplete_during_an_assignment_is_counted() {
    let imported = second_assignment_imported_alone(call(100, 10), unpriced(50));

    assert!(imported.usage().cost_incomplete);
}

/// Pins the stored bytes, field order included: a log written before and after must be the same.
#[test]
fn an_open_and_a_settled_assignment_are_stored_byte_for_byte() {
    let head = r#"{"delegating_session_id":"00000000-0000-0000-0000-000000000000","spawn_tool_call_id":"spawn-1","definition":"general","assignment":{"provenance":"DelegatingAssistant","text":"Inspect"},"label":"Inspection","#;
    let tail = r#""assistant_turns_at_start":3}"#;
    let usage = r#""usage_at_start":{"tokens":{"input":100,"cached":0,"output":10},"cost":7,"cost_incomplete":false,"last_call":null},"#;
    let open = format!(r#"{head}"outcome":null,"assignment_number":4,{usage}{tail}"#);
    let settled = format!(
        r#"{head}"outcome":{{"Completed":{{"response":"done"}}}},"assignment_number":4,{usage}{tail}"#
    );
    let first = format!(r#"{head}"outcome":null}}"#);
    for stored in [open, settled, first] {
        let metadata: DelegationMetadata = serde_json::from_str(&stored).unwrap();
        assert_eq!(serde_json::to_string(&metadata).unwrap(), stored);
    }
}
