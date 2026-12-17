//! The Replicas of a thread: the root and each Subagent, folded from the Daemon's updates.

use chrono::Utc;
use uuid::Uuid;

use crate::acp::replicas::{Failure, Replicas};
use crate::agent::types::event::{LiveDelta, SessionEvent};
use crate::agent::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Item, LiveChange, RunOutcome,
    Session,
};
use crate::project::SessionOrigin;
use crate::protocol::{ChildSnapshot, Snapshot, Update};
use crate::session_store::log::LogLine;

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

pub(super) fn snapshot(root: Session, children: Vec<ChildSnapshot>) -> Snapshot {
    Snapshot {
        seq: 0,
        session: root,
        live: Vec::new(),
        children,
    }
}

/// The first line of a Subagent's feed: the whole Subagent.
fn created(child: &Session) -> Update {
    Update::Committed {
        lines: vec![LogLine {
            seq: 1,
            at: Utc::now(),
            request_id: None,
            event: SessionEvent::Created {
                id: child.id(),
                kind: child.kind().clone(),
                origin: SessionOrigin::new("/work".into(), "/work".into()).unwrap(),
                branch: None,
                created_at: Utc::now(),
                session: Box::new(child.clone()),
            },
            end: true,
        }],
    }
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

/// The text the Session's last assistant turn has streamed.
fn said(session: &Session) -> String {
    session
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .map(|turn| {
            turn.items()
                .iter()
                .filter_map(|item| match &**item {
                    Item::Response(response) => Some(response.text().into_owned()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

fn outcome(session: &Session) -> Option<RunOutcome> {
    session.delegation().unwrap().outcome().cloned()
}

#[test]
fn a_subagent_announced_by_the_root_follows_its_lines_and_ends() {
    let root = Session::default();
    let child = subagent(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    assert!(replicas.child(child.id()).is_none());

    replicas.apply(root.id(), started(&child)).unwrap();
    replicas.apply(child.id(), created(&child)).unwrap();
    for update in say("combing the repository") {
        replicas.apply(child.id(), update).unwrap();
    }
    let copy = replicas.child(child.id()).expect("followed");
    assert_eq!(said(copy), "combing the repository");
    assert_eq!(outcome(copy), None);

    replicas
        .apply(root.id(), ended(&child, completed()))
        .unwrap();
    let copy = replicas.child(child.id()).expect("still held, settled");
    assert_eq!(outcome(copy), Some(completed()));
    for update in say(" and more") {
        replicas.apply(child.id(), update).unwrap();
    }
    assert_eq!(
        said(replicas.child(child.id()).unwrap()),
        "combing the repository",
        "nothing folds after the end"
    );
}

#[test]
fn the_subagents_of_a_snapshot_are_followed_from_where_it_left_them() {
    let root = Session::default();
    let child = subagent(&root);
    let listed = ChildSnapshot {
        session_id: child.id(),
        seq: 1,
        session: child.clone(),
        live: Vec::new(),
    };
    let mut replicas = Replicas::new(snapshot(root.clone(), vec![listed]));

    for update in say("picking up") {
        replicas.apply(child.id(), update).unwrap();
    }

    assert_eq!(said(replicas.child(child.id()).unwrap()), "picking up");
    // Its lines up to the Snapshot are not folded twice.
    replicas.apply(child.id(), created(&child)).unwrap();
    assert_eq!(said(replicas.child(child.id()).unwrap()), "picking up");
}

#[test]
fn a_feed_nobody_announced_is_ignored() {
    let root = Session::default();
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    let stranger = Uuid::new_v4();

    for update in say("who is this") {
        replicas.apply(stranger, update).unwrap();
    }

    assert!(replicas.child(stranger).is_none());
    assert!(replicas.root().turns().is_empty());
}

#[test]
fn a_lag_or_close_of_a_subagents_feed_is_not_the_threads() {
    let root = Session::default();
    let child = subagent(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    replicas.apply(root.id(), started(&child)).unwrap();

    replicas.apply(child.id(), Update::Lagged).unwrap();
    replicas.apply(child.id(), Update::Closed).unwrap();
}

#[test]
fn a_lag_or_close_of_the_root_ends_the_thread() {
    let root = Session::default();
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));

    assert!(matches!(
        replicas.apply(root.id(), Update::Lagged),
        Err(Failure::Lagged)
    ));
    assert!(matches!(
        replicas.apply(root.id(), Update::Closed),
        Err(Failure::Closed)
    ));
}

#[test]
fn a_line_that_does_not_fold_ends_the_thread() {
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

    assert!(matches!(folded, Err(Failure::Fold(_))), "{folded:?}");
}
