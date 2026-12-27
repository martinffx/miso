//! A Subagent that restarts, followed through the root's Feed.

use super::*;

/// Everything `follow` sends until `done` accepts a message, with that message last.
async fn read_until(
    follow: &mut Follow,
    done: impl Fn(&ServerMessage) -> bool,
) -> Vec<ServerMessage> {
    let mut read = Vec::new();
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), follow.next())
            .await
            .expect("the follow sends the next message");
        let message = next.expect("the follow has not ended");
        let last = done(&message);
        read.push(message);
        if last {
            return read;
        }
    }
}

fn child_ended(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::SessionUpdate {
            update: Update::Live {
                change: LiveChange::ChildEnded { .. },
                ..
            },
            ..
        }
    )
}

/// The lines a child sent: what its catch-up brings once the root has announced it.
fn child_lines(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::SessionUpdate {
            update: Update::Committed { .. },
            ..
        }
    )
}

fn child_started(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::SessionUpdate {
            update: Update::Live {
                change: LiveChange::ChildStarted { .. },
                ..
            },
            ..
        }
    )
}

/// A Client following the root while one Subagent works through two Assignments: it is started,
/// ends, is reopened and started again.
#[tokio::test]
async fn a_follower_sees_both_assignments_of_a_subagent_that_restarts() {
    use miso_core::types::event::{SessionEvent, SessionField};
    use miso_core::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome, Session,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let mut root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let root_id = root.session().id();
    let children = ChildFeeds::default();
    let mut follow = Follow::new(root_id, children.clone(), store.clone());
    follow.watch(root.attach(None).await.unwrap());
    let completed = |response: &str| RunOutcome::Completed {
        response: response.into(),
    };
    let child = Session::delegated_from(
        Session::default(),
        DelegationMetadata::new(
            root_id,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    );
    let child_id = child.id();
    let announce = |root: &mut LiveSession, change: LiveChange| root.change(|d| d.emit(change));

    // Assignment 0.
    let mut running = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    children.insert(child_id, running.feed_handle());
    announce(
        &mut root,
        LiveChange::ChildStarted {
            session_id: child_id,
            delegation: running.session().delegation().unwrap().clone(),
        },
    );
    let mut seen = read_until(&mut follow, child_started).await;
    seen.extend(read_until(&mut follow, child_lines).await);
    running.change(|d| {
        d.apply_decider(|s| s.settle_delegation(completed("first")))
            .unwrap()
    });
    running.flush().await.unwrap();
    running.close().await;
    children.remove(child_id);
    announce(
        &mut root,
        LiveChange::ChildEnded {
            session_id: child_id,
            outcome: completed("first"),
        },
    );
    seen.extend(read_until(&mut follow, child_ended).await);

    // The Subagent is reopened and starts Assignment 1.
    let mut running = LiveSession::reopen_child(store, root_id, child_id).unwrap();
    running.change(|d| d.apply_decider(|s| s.open_assignment()).unwrap());
    running.flush().await.unwrap();
    children.insert(child_id, running.feed_handle());
    announce(
        &mut root,
        LiveChange::ChildStarted {
            session_id: child_id,
            delegation: running.session().delegation().unwrap().clone(),
        },
    );
    seen.extend(read_until(&mut follow, child_started).await);
    seen.extend(read_until(&mut follow, child_lines).await);
    running.change(|d| {
        d.apply_decider(|s| s.settle_delegation(completed("second")))
            .unwrap()
    });
    running.flush().await.unwrap();
    running.close().await;
    children.remove(child_id);
    announce(
        &mut root,
        LiveChange::ChildEnded {
            session_id: child_id,
            outcome: completed("second"),
        },
    );
    seen.extend(read_until(&mut follow, child_ended).await);

    // The child's lines, as a Client takes them: each line once, by its number.
    let mut lines = std::collections::BTreeMap::new();
    for message in &seen {
        if let ServerMessage::SessionUpdate {
            session_id,
            update: Update::Committed { lines: sent },
        } = message
            && *session_id == child_id
        {
            for line in sent {
                let held = lines.insert(line.seq, line.clone());
                assert!(
                    held.is_none_or(|held| held == *line),
                    "line {} was sent again, differently",
                    line.seq
                );
            }
        }
    }
    let numbers: Vec<_> = lines.keys().copied().collect();
    assert_eq!(
        numbers,
        (1..=numbers.len() as u64).collect::<Vec<_>>(),
        "no gap"
    );
    assert!(
        lines.values().any(|line| matches!(
            line.event,
            SessionEvent::SessionSet(SessionField::AssignmentOpened)
        )),
        "the second Assignment's opening reaches the Client"
    );
    let rebuilt = lines.values().fold(Session::default(), |session, line| {
        session.fold(&line.event).unwrap()
    });
    let delegation = rebuilt.delegation().unwrap();
    assert_eq!(delegation.assignment_number(), 1);
    assert_eq!(delegation.outcome(), Some(&completed("second")));
}
