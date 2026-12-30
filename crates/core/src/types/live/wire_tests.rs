use super::*;
use crate::protocol::PreparationFailureReason;

/// `LiveChange` is not comparable, so compare what it writes.
fn assert_round_trips(change: LiveChange) {
    let wire = serde_json::to_value(&change).unwrap();
    let back: LiveChange = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&back).unwrap(), wire);
}

#[test]
fn a_context_breakdown_replaces_and_clears_the_shared_estimate() {
    use crate::types::{ContextFill, ContextItem, ContextKind};

    let change = LiveChange::ContextBreakdown(Some(Arc::new(ContextBreakdown {
        model: "openai/gpt-test".parse().unwrap(),
        fill: ContextFill {
            used: 42,
            window: None,
        },
        items: vec![ContextItem {
            kind: ContextKind::SystemPrompt,
            tokens: 42,
        }],
    })));
    let wire = serde_json::to_value(&change).unwrap();
    let restored = Session::default().apply_live(&serde_json::from_value(wire).unwrap());
    assert_eq!(restored.live().context_breakdown().unwrap().fill.used, 42);
    let ended = LiveChange::ChildEnded {
        session_id: Uuid::new_v4(),
        outcome: RunOutcome::Completed {
            response: "done".into(),
        },
        context_breakdown: Some((3, restored.live().context_breakdown().unwrap().clone())),
    };
    let wire = serde_json::to_value(&ended).unwrap();
    assert_eq!(wire["ChildEnded"]["assignment_context"][0], 3);
    assert_round_trips(ended);

    let mut old = wire;
    let fields = old["ChildEnded"].as_object_mut().unwrap();
    let numbered = fields.remove("assignment_context").unwrap();
    fields.insert("context_breakdown".into(), numbered[1].clone());
    let LiveChange::ChildEnded {
        outcome,
        context_breakdown,
        ..
    } = serde_json::from_value(old).unwrap()
    else {
        panic!("expected the earlier end notification");
    };
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            response: "done".into()
        }
    );
    assert!(context_breakdown.is_none());

    assert!(!restored.same(&Session::default()));
    assert!(restored.same(&restored.apply_live(&change)));
    assert!(
        restored
            .apply_live(&LiveChange::ContextBreakdown(None))
            .live()
            .context_breakdown()
            .is_none()
    );
}

#[test]
fn live_changes_round_trip() {
    assert_round_trips(LiveChange::Mode("plan".into()));
    assert_round_trips(LiveChange::Config(test_config_state()));
    assert_round_trips(LiveChange::Error(None));
    assert_round_trips(LiveChange::Error(Some(AgentError::Other("oops".into()))));
    for status in [
        McpStatus::Connecting,
        McpStatus::Connected,
        McpStatus::Disabled,
        McpStatus::Failed("could not be started".into()),
    ] {
        assert_round_trips(LiveChange::Mcp(Arc::new(McpState {
            servers: vec![McpServerState::new("docs", status)],
            problems: vec![McpProblem {
                label: "bad".into(),
                reason: "why".into(),
            }],
        })));
    }
    assert_round_trips(LiveChange::ProjectServers(None));
    assert_round_trips(LiveChange::ProjectServers(Some(Arc::new(
        ProjectServersSummary {
            hash: crate::config::FileHash::of(b"{}"),
            answer: Some(crate::config::ServerAnswer::Declined),
            servers: Vec::new(),
        },
    ))));
    assert_round_trips(LiveChange::PreparationFailed {
        submission_id: Uuid::new_v4(),
        failures: vec![PreparationFailure {
            token: "@gone.md".into(),
            reason: PreparationFailureReason::MissingFile,
        }],
    });
    let child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn".into(),
            "general".into(),
            None,
            crate::types::DelegatedAssignment {
                provenance: crate::types::AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "label".into(),
        ),
    );
    assert_round_trips(LiveChange::ChildStarted {
        session_id: child.id(),
        delegation: child.delegation().unwrap().clone(),
    });
    for outcome in [
        RunOutcome::Completed {
            response: "ok".into(),
        },
        RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: "half".into(),
        },
        RunOutcome::Cancelled {
            incomplete_response: String::new(),
        },
    ] {
        let ended = LiveChange::ChildEnded {
            session_id: child.id(),
            context_breakdown: None,
            outcome,
        };
        let old = serde_json::to_value(&ended).unwrap();
        assert!(old["ChildEnded"].get("context_breakdown").is_none());
        assert!(old["ChildEnded"].get("assignment_context").is_none());
        assert_round_trips(ended);
    }
}

#[test]
fn a_turn_output_live_change_round_trips_and_sets_the_tally() {
    let tally = TurnOutput::start(Uuid::new_v4());
    assert_round_trips(LiveChange::TurnOutput(tally));

    let session = Session::default().apply_live(&LiveChange::TurnOutput(tally));

    assert_eq!(*session.live().turn_output(), tally);
    assert!(!session.same(&Session::default()));
}

#[test]
fn an_unknown_live_change_is_rejected() {
    assert!(serde_json::from_str::<LiveChange>(r#"{"Teleport":"x"}"#).is_err());
}

#[test]
fn a_config_change_keeps_its_value() {
    let state = test_config_state();
    let wire = serde_json::to_string(&LiveChange::Config(state.clone())).unwrap();
    let LiveChange::Config(back) = serde_json::from_str(&wire).unwrap() else {
        panic!("expected a config change");
    };
    assert_eq!(*back, *state);
}

#[test]
fn an_mcp_state_without_the_newer_fields_still_deserializes() {
    let old = r#"{"servers":[{"name":"docs","status":"Connected"}],"problems":[]}"#;

    let state: McpState = serde_json::from_str(old).unwrap();

    assert_eq!(
        state.servers,
        [McpServerState::new("docs", McpStatus::Connected)]
    );
}
