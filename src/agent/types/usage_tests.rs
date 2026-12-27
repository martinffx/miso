//! Session Usage on the Session: the `record_usage` decider, the usage events and their folds,
//! sameness, and the stored shape.

use super::event::SessionEvent;
use super::*;
use crate::agent::types::apply_certain_decider;
use crate::identity::Same;
use crate::miso_core::provider::types::{MicroUsd, TokenCounts};

fn call(input: u64, output: u64, cost: CallCost) -> CallUsage {
    CallUsage {
        tokens: TokenCounts {
            input,
            cached: 0,
            output,
        },
        cost,
        context: ContextFill {
            used: input + output,
            window: Some(1_000),
        },
    }
}

fn recorded(session: &mut Session, usage: CallUsage) -> Vec<SessionEvent> {
    let decided = session.record_usage(usage);
    let events = decided.events.clone();
    *session = events
        .iter()
        .fold(session.clone(), |held, event| held.update(event).unwrap());
    events
}

#[test]
fn record_usage_emits_usage_recorded_and_the_fold_updates_the_totals() {
    let mut session = Session::default();
    let usage = call(100, 20, CallCost::Billed(MicroUsd(300)));

    let events = recorded(&mut session, usage);

    assert_eq!(events, [SessionEvent::UsageRecorded { usage }]);
    assert_eq!(session.usage().tokens, usage.tokens);
    assert_eq!(session.usage().cost, MicroUsd(300));
    assert_eq!(session.usage().context_percent(), Some(12));
}

#[test]
fn usage_absorbed_adds_totals_and_leaves_last_call_unchanged() {
    let mut session = Session::default();
    recorded(
        &mut session,
        call(100, 20, CallCost::Estimated(MicroUsd(10))),
    );
    let last_call = session.usage().last_call;
    let mut child = SessionUsage::default();
    child.record(call(5_000, 900, CallCost::Unknown));

    let next = session
        .update(&SessionEvent::UsageAbsorbed { usage: child })
        .unwrap();

    assert_eq!(next.usage().tokens.input, 5_100);
    assert_eq!(next.usage().cost, MicroUsd(10));
    assert!(next.usage().cost_incomplete);
    assert_eq!(next.usage().last_call, last_call);
}

#[test]
fn a_session_with_usage_is_not_same_as_one_without() {
    let before = Session::default();
    let mut after = before.clone();
    assert!(before.same(&after));

    recorded(&mut after, call(1, 1, CallCost::Unknown));

    assert!(!before.same(&after));
    assert!(after.same(&after.clone()));
}

#[test]
fn a_session_with_usage_round_trips_through_raw_session() {
    let mut session = Session::default();
    recorded(&mut session, call(100, 20, CallCost::Billed(MicroUsd(300))));
    let mut child = SessionUsage::default();
    child.record(call(5, 5, CallCost::Unknown));
    session = session
        .update(&SessionEvent::UsageAbsorbed { usage: child })
        .unwrap();

    let json = serde_json::to_string(&session).unwrap();
    let loaded = Session::from_json_for_test(&json).unwrap();

    assert_eq!(loaded.usage(), session.usage());
}

#[test]
fn a_session_without_usage_omits_the_field_and_a_stored_one_without_it_loads_empty() {
    let session = Session::default();

    let json = serde_json::to_value(&session).unwrap();
    let loaded = Session::from_value_for_test(json.clone()).unwrap();

    assert!(json.get("usage").is_none());
    assert!(loaded.usage().is_empty());
}

#[test]
fn the_usage_events_keep_their_logged_shape() {
    let usage = CallUsage {
        tokens: TokenCounts {
            input: 1_200,
            cached: 200,
            output: 300,
        },
        cost: CallCost::Billed(MicroUsd(420)),
        context: ContextFill {
            used: 1_500,
            window: Some(1_000_000),
        },
    };
    let mut child = SessionUsage::default();
    child.record(usage);
    child.record(CallUsage {
        cost: CallCost::Unknown,
        ..usage
    });

    assert_eq!(
        serde_json::to_value(SessionEvent::UsageRecorded { usage }).unwrap(),
        serde_json::json!({
            "type": "UsageRecorded",
            "usage": {
                "tokens": {"input": 1_200, "cached": 200, "output": 300},
                "cost": {"Billed": 420},
                "context": {"used": 1_500, "window": 1_000_000},
            },
        })
    );
    assert_eq!(
        serde_json::to_value(SessionEvent::UsageAbsorbed { usage: child }).unwrap(),
        serde_json::json!({
            "type": "UsageAbsorbed",
            "usage": {
                "tokens": {"input": 2_400, "cached": 400, "output": 600},
                "cost": 420,
                "cost_incomplete": true,
                "last_call": {"used": 1_500, "window": 1_000_000},
            },
        })
    );
}

#[test]
fn a_decider_result_applies_through_the_draft() {
    let mut session = Session::default();

    apply_certain_decider(&mut session, |s| {
        s.record_usage(call(1, 1, CallCost::Unknown))
    });

    assert!(session.usage().cost_incomplete);
}

fn settled_child(parent: &Session, usage: &[CallUsage]) -> Session {
    let mut child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        )
        .with_outcome(Some(RunOutcome::Completed {
            response: "done".into(),
        })),
    );
    for call in usage {
        recorded(&mut child, *call);
    }
    child
}

#[test]
fn importing_a_child_with_usage_adds_its_totals_and_keeps_the_last_call() {
    let mut parent = Session::default();
    recorded(&mut parent, call(100, 20, CallCost::Billed(MicroUsd(300))));
    let last_call = parent.usage().last_call;
    let child = settled_child(
        &parent,
        &[call(5_000, 900, CallCost::Billed(MicroUsd(100_000)))],
    );

    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&child)));

    assert_eq!(parent.usage().tokens.input, 5_100);
    assert_eq!(parent.usage().tokens.output, 920);
    assert_eq!(parent.usage().cost, MicroUsd(100_300));
    assert_eq!(parent.usage().last_call, last_call);
}

#[test]
fn importing_a_child_without_usage_emits_no_usage_absorbed() {
    let parent = Session::default();
    let child = settled_child(&parent, &[]);

    let decided = parent.import_child_result(&child);

    assert!(decided.value);
    assert!(
        !decided
            .events
            .iter()
            .any(|event| matches!(event, SessionEvent::UsageAbsorbed { .. }))
    );
}

#[test]
fn importing_the_same_child_twice_absorbs_once() {
    let mut parent = Session::default();
    let child = settled_child(&parent, &[call(5_000, 900, CallCost::Unknown)]);

    apply_certain_decider(&mut parent, |s| s.import_child_result(&child));
    let second = parent.import_child_result(&child);
    apply_certain_decider(&mut parent, |s| s.import_child_result(&child));

    assert!(second.events.is_empty());
    assert_eq!(parent.usage().tokens.input, 5_000);
}
