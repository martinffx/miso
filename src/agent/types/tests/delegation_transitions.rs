//! The delivery rules of a Delegated Result Turn, driven through the Session methods, and the
//! guarantee that a refused or no-op transition publishes nothing (`Same`).
use super::*;
use crate::agent::types::delegation::SettleError;
use crate::identity::Same;

fn child_of(parent: &Session, outcome: RunOutcome) -> Session {
    Session::delegated(Default::default(), child_metadata(parent).settled(outcome))
}

fn child_metadata(parent: &Session) -> DelegationMetadata {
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
}

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

fn delivery(session: &Session) -> ResultDeliveryState {
    let Turn::DelegatedResult(result) = &**session.turns().last().unwrap() else {
        panic!("expected a delegated result last");
    };
    result.attribution().delivery
}

fn with_result(state: ResultDeliveryState) -> Session {
    let mut parent = Session::new();
    let child = child_of(&parent, completed());
    assert!(parent.import_child_result(&child));
    match state {
        ResultDeliveryState::Pending => {}
        ResultDeliveryState::Submitting => parent.select_child_results(true),
        ResultDeliveryState::Accepted => {
            parent.select_child_results(true);
            assert!(parent.accept_child_results());
        }
    }
    parent
}

#[test]
fn legal_delivery_transitions_walk_pending_submitting_accepted() {
    let mut parent = with_result(ResultDeliveryState::Pending);
    assert_eq!(delivery(&parent), ResultDeliveryState::Pending);
    parent.select_child_results(false);
    assert_eq!(delivery(&parent), ResultDeliveryState::Submitting);
    parent.revert_child_results();
    assert_eq!(delivery(&parent), ResultDeliveryState::Pending);
    parent.select_child_results(false);
    assert!(parent.accept_child_results());
    assert_eq!(delivery(&parent), ResultDeliveryState::Accepted);
}

#[test]
fn refused_delivery_transitions_leave_the_session_same() {
    // Accept and revert need a Submitting result; select needs a Pending one.
    for state in [ResultDeliveryState::Pending, ResultDeliveryState::Accepted] {
        let mut session = with_result(state);
        let before = session.clone();
        assert!(!session.accept_child_results(), "{state:?}");
        session.revert_child_results();
        assert!(session.same(&before), "{state:?}");
    }
    for state in [
        ResultDeliveryState::Submitting,
        ResultDeliveryState::Accepted,
    ] {
        let mut session = with_result(state);
        let before = session.clone();
        session.select_child_results(true);
        assert!(session.same(&before), "{state:?}");
    }
}

#[test]
fn a_cancelled_result_waits_for_an_explicit_prompt_and_stays_same() {
    let mut parent = Session::new();
    let child = child_of(
        &parent,
        RunOutcome::Cancelled {
            incomplete_response: "partial".into(),
        },
    );
    assert!(parent.import_child_result(&child));
    let before = parent.clone();
    parent.select_child_results(false);
    assert!(parent.same(&before));
    parent.select_child_results(true);
    assert_eq!(delivery(&parent), ResultDeliveryState::Submitting);
}

#[test]
fn refused_import_and_settlement_leave_the_session_same() {
    let mut parent = Session::new();
    let child = child_of(&parent, completed());
    assert!(parent.import_child_result(&child));
    let before = parent.clone();
    // Already imported, a root as child, a stranger's child, and an unsettled child.
    assert!(!parent.import_child_result(&child));
    assert!(!parent.import_child_result(&Session::new()));
    let stranger = child_of(&Session::new(), completed());
    assert!(!parent.import_child_result(&stranger));
    let unsettled = Session::delegated(Default::default(), child_metadata(&parent));
    assert!(!parent.import_child_result(&unsettled));
    assert!(parent.same(&before));

    let mut root = Session::new();
    let root_before = root.clone();
    assert_eq!(
        root.settle_delegation(completed()),
        Err(SettleError::NotDelegated)
    );
    assert!(root.same(&root_before));

    let mut settled = child_of(&parent, completed());
    let settled_before = settled.clone();
    assert!(settled.settle_delegation(completed()).is_err());
    assert!(settled.same(&settled_before));
}
