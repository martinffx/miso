//! The Replicas of a thread: the root and each Subagent, folded from the Daemon's updates.

use chrono::Utc;
use uuid::Uuid;

use super::harness::HeldChild;
use miso_client::{Gap, ListedSubagent, Replicas, Snapshot, Update, load_subagents};
use miso_core::session_log::LogLine;
use miso_core::types::event::{LiveDelta, SessionEvent};
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, LiveChange, RunOutcome, Session,
};

/// A running Subagent of `root`.
pub(super) fn subagent(root: &Session) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "assignment".into(),
            },
            "general label".into(),
        ),
    )
}

/// An attach Snapshot of `root` that lists `children` without their Sessions.
pub(super) fn snapshot(root: Session, children: Vec<HeldChild>) -> Snapshot {
    Snapshot {
        seq: 0,
        session: root,
        live: Vec::new(),
        context_breakdown: None,
        subagents: children
            .iter()
            .map(|child| ListedSubagent::of(&child.session).expect("a Subagent"))
            .collect(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    }
}

/// The Replicas of `snapshot` with each Subagent's Session loaded.
pub(super) fn replicas_with(root: Session, children: Vec<HeldChild>) -> Replicas {
    let mut replicas = Replicas::new(snapshot(root, children.clone()));
    load_subagents(
        &mut replicas,
        children.into_iter().map(|child| (child.seq, child.session)),
    );
    replicas
}

pub(super) fn started(child: &Session) -> Update {
    Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        },
    }
}

pub(super) fn ended(child: &Session, outcome: RunOutcome) -> Update {
    Update::Live {
        after_seq: 0,
        change: LiveChange::ChildEnded {
            session_id: child.id(),
            context_breakdown: None,
            outcome,
        },
    }
}

fn say(text: &str) -> [Update; 2] {
    let item_id = Uuid::new_v4();
    [
        Update::Delta {
            after_seq: 1,
            delta: LiveDelta::AssistantTurnStarted {
                turn_id: Uuid::new_v4(),
                started_at: Utc::now(),
            },
        },
        Update::Delta {
            after_seq: 1,
            delta: LiveDelta::TextChunk {
                item_id,
                text: text.into(),
            },
        },
    ]
}

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

#[test]
fn a_subagent_announced_by_the_root_is_unfinished_until_the_root_ends_it() {
    let root = Session::default();
    let child = subagent(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    assert!(!replicas.subagents_unfinished());

    replicas.apply(root.id(), started(&child)).unwrap();
    assert!(replicas.subagents_unfinished());

    replicas
        .apply(root.id(), ended(&child, completed()))
        .unwrap();
    assert!(!replicas.subagents_unfinished());
}

#[test]
fn a_subagents_feed_that_does_not_fold_is_a_gap_and_cannot_end_the_thread() {
    let root = Session::default();
    let child = subagent(&root);
    let listed = HeldChild {
        session_id: child.id(),
        seq: 1,
        session: child.clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    };
    let mut replicas = replicas_with(root.clone(), vec![listed]);
    let before = replicas.root().clone();
    assert!(replicas.subagents_unfinished());

    // A child joined mid-turn gets a chunk with no `AssistantTurnStarted` before it.
    let chunk = Update::Delta {
        after_seq: 1,
        delta: LiveDelta::TextChunk {
            item_id: Uuid::new_v4(),
            text: "midway".into(),
        },
    };
    assert!(matches!(
        replicas.apply(child.id(), chunk),
        Err(Gap::Fold(_))
    ));

    assert_eq!(replicas.root().turns().len(), before.turns().len());
    assert!(replicas.subagents_unfinished());
}

#[test]
fn a_feed_nobody_announced_is_ignored() {
    let root = Session::default();
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    let stranger = Uuid::new_v4();

    for update in say("who is this") {
        replicas.apply(stranger, update).unwrap();
    }

    assert!(replicas.root().turns().is_empty());
}

#[test]
fn a_lag_of_a_subagents_feed_is_a_gap_and_its_close_is_not() {
    let root = Session::default();
    let child = subagent(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    replicas.apply(root.id(), started(&child)).unwrap();

    assert!(matches!(
        replicas.apply(child.id(), Update::Lagged),
        Err(Gap::Lagged)
    ));
    replicas.apply(child.id(), Update::Closed).unwrap();
}

#[test]
fn a_lag_or_close_of_the_root_is_a_gap() {
    let root = Session::default();
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));

    assert!(matches!(
        replicas.apply(root.id(), Update::Lagged),
        Err(Gap::Lagged)
    ));
    assert!(matches!(
        replicas.apply(root.id(), Update::Closed),
        Err(Gap::Closed)
    ));
}

#[test]
fn a_line_that_does_not_fold_is_a_gap() {
    let root = Session::default();
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    // The removal of a turn the Session never had.
    let lines = vec![LogLine {
        seq: 1,
        at: Utc::now(),
        request_id: None,
        event: SessionEvent::TurnRemoved {
            turn_id: Uuid::new_v4(),
        },
        end: true,
    }];

    let folded = replicas.apply(root.id(), Update::Committed { lines });

    assert!(matches!(folded, Err(Gap::Fold(_))), "{folded:?}");
}
