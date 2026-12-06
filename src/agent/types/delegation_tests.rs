use super::*;
use crate::agent::types::apply_certain_decider;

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
    apply_certain_decider(&mut parent, |s| s.select_child_results(true));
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
    apply_certain_decider(&mut parent, |s| s.select_child_results(true));
    apply_certain_decider(&mut parent, Session::revert_child_results);
    assert!(parent.has_pending_child_results());
    assert!(!parent.has_submitting_child_results());
}

#[test]
fn cancelled_result_selected_later_moves_after_intervening_turns() {
    let mut parent = Session::new();
    let cancelled = child(
        &parent,
        RunOutcome::Cancelled {
            incomplete_response: "partial".into(),
        },
    );
    apply_certain_decider(&mut parent, |s| s.import_child_result(&cancelled));
    // Cancelled outcomes wait for an explicit prompt; a non-explicit selection
    // must leave it Pending, invisible to the projection.
    apply_certain_decider(&mut parent, |s| s.select_child_results(false));
    assert!(parent.has_pending_child_results());

    // Work continues while the result stays hidden: a later turn is appended
    // and answered without the model ever having seen the pending result.
    apply_start_assistant_turn(&mut parent).unwrap();
    apply_response_text(&mut parent, "later reply").unwrap();
    apply_decider(&mut parent, |s| s.finalize_assistant_turn()).unwrap();
    assert_eq!(parent.turns().len(), 2);
    assert!(matches!(&*parent.turns()[0], Turn::DelegatedResult(_)));

    // Now the result becomes visible. It must be appended after the turn the
    // model already replied to, not spliced back into its original position.
    apply_certain_decider(&mut parent, |s| s.select_child_results(true));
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
    apply_certain_decider(&mut parent, |s| s.interrupt_assistant_turn());
    assert!(!apply_certain_decider(&mut parent, |s| {
        s.recover_open_tool_response_turns()
    }));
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
    apply_certain_decider(&mut parent, |s| s.interrupt_assistant_turn());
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

#[cfg(feature = "daemon")]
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
                    shell: None,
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

#[cfg(feature = "daemon")]
fn with_child(mut parent: Session, child: Session) -> Session {
    parent.live_mut().put_child(child);
    parent
}

#[cfg(feature = "daemon")]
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

#[cfg(feature = "daemon")]
#[test]
fn an_unsettled_child_holds_its_parent_unless_it_is_parked() {
    let parent = Session::new();

    // Its turns have all ended, but it has not settled: its answer is still to be delivered.
    let mut ended = child_with(&parent, None, None);
    apply_start_assistant_turn(&mut ended).unwrap();
    apply_response_text(&mut ended, "done").unwrap();
    apply_certain_decider(&mut ended, |s| s.finalize_assistant_turn().unwrap());
    assert!(with_child(parent.clone(), ended).is_executing());

    let mut parked = child_with(&parent, None, None);
    parked_on_shell_approval(&mut parked);
    assert!(!with_child(parent.clone(), parked).is_executing());

    let settled = child(
        &parent,
        RunOutcome::Completed {
            response: "answer".into(),
        },
    );
    assert!(!with_child(parent, settled).is_executing());
}
