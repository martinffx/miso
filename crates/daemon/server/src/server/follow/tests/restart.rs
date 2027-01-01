//! A Subagent that restarts, followed through the root's Feed.

use super::*;
use miso_core::types::{
    CallCost, CallUsage, ContextBreakdown, ContextFill, ContextItem, ContextKind,
};

fn report(running: &mut LiveSession, used: u64) {
    report_as(running, used, "openai/gpt-test");
}

fn report_as(running: &mut LiveSession, used: u64, name: &str) {
    let fill = ContextFill { used, window: None };
    let model = name.parse().unwrap();
    running.change(|draft| {
        draft.apply_certain_decider(|s| {
            s.record_usage(
                &model,
                CallUsage {
                    tokens: miso_core::provider::types::TokenCounts {
                        input: used,
                        ..Default::default()
                    },
                    cost: CallCost::Unknown,
                    context: fill,
                },
            )
        });
        draft.emit(LiveChange::ContextBreakdown(Some(std::sync::Arc::new(
            ContextBreakdown {
                model,
                fill,
                items: vec![ContextItem {
                    kind: ContextKind::Other,
                    tokens: used,
                }],
            },
        ))));
    });
}

#[tokio::test]
async fn child_snapshot_only_uses_the_matching_settled_copy() {
    use miso_core::types::RunOutcome;
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let id = Uuid::new_v4();
    let children = ChildFeeds::default();
    let mut follow = follow_of(store.clone(), id, children.clone());
    let mut child = LiveSession::start_child(store.clone(), child_of(id)).unwrap();
    let child_id = child.session().id();
    report_as(&mut child, 53, "openai/previous");
    child.change(|draft| {
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "first".into(),
                })
            })
            .unwrap()
    });
    let previous = child.session().clone();
    child.close().await.unwrap();
    let mut child = LiveSession::reopen_child(store, id, child_id).unwrap();
    child.change(|d| d.apply_decider(|s| s.open_assignment()).unwrap());
    report(&mut child, 53);
    let running = child.session().clone();
    report_as(&mut child, 53, "openai/final");
    child.change(|draft| {
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap()
    });
    let finished = child.session().clone();
    child.close().await.unwrap();

    // The root snapshot saw the earlier call, but the child's feed has gone away.
    for copy in [&running, &previous] {
        children.hold(copy.clone());
        let snapshot = load(&mut follow, child_id).await.unwrap();
        assert_eq!(snapshot.session.usage().last_call, copy.usage().last_call);
        assert!(snapshot.context_breakdown.is_none());
    }
    children.retire(&finished);
    let snapshot = load(&mut follow, child_id).await.unwrap();
    assert_eq!(
        snapshot.context_breakdown.as_ref(),
        finished.live().context_breakdown()
    );
}

#[tokio::test]
async fn a_delayed_client_only_uses_the_last_replayed_assignments_breakdown() {
    use miso_client::{Replicas, Snapshot, Work};
    use miso_core::types::RunOutcome;
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let root = Session::default();
    let id = root.id();
    let mut replicas = Replicas::new(Snapshot::of(0, root.clone(), vec![]));
    let mut child = LiveSession::start_child(store.clone(), child_of(id)).unwrap();
    let child_id = child.session().id();
    let mut assignments = Vec::new();
    for label in ["openai/first", "openai/last"] {
        let start = LiveChange::ChildStarted {
            session_id: child_id,
            delegation: child.session().delegation().unwrap().clone(),
        };
        report_as(&mut child, 53, label);
        let outcome = RunOutcome::Completed {
            response: "done".into(),
        };
        child.change(|draft| {
            draft
                .apply_decider(|s| s.settle_delegation(outcome.clone()))
                .unwrap()
        });
        let end = LiveChange::ChildEnded {
            session_id: child_id,
            outcome,
            context_breakdown: child.session().assignment_breakdown(),
        };
        assignments.push((start, end));
        if label == "openai/first" {
            child.close().await.unwrap();
            child = LiveSession::reopen_child(store.clone(), id, child_id).unwrap();
            child.change(|d| d.apply_decider(|s| s.open_assignment()).unwrap());
        }
    }
    let finished = child.session().clone();
    child.close().await.unwrap();

    let lines = finished_lines(&store, id, child_id).unwrap();
    // A restart whose write failed can leave only the first Assignment on disk.
    let mut behind = Replicas::new(Snapshot::of(0, root.clone(), vec![]));
    let failure = RunOutcome::Failed {
        error: "write failed".into(),
        incomplete_response: String::new(),
    };
    behind
        .apply(
            id,
            Update::Live {
                after_seq: 0,
                change: assignments[1].0.clone(),
            },
        )
        .unwrap();
    behind
        .apply(
            child_id,
            Update::Committed {
                lines: lines[..3].to_vec(),
            },
        )
        .unwrap();
    assert!(behind.subagents_unfinished());
    behind
        .apply(
            id,
            Update::Live {
                after_seq: 0,
                change: LiveChange::ChildEnded {
                    session_id: child_id,
                    outcome: failure.clone(),
                    context_breakdown: finished.assignment_breakdown(),
                },
            },
        )
        .unwrap();
    assert!(!behind.subagents_unfinished());
    let previous = behind.subagents().next().unwrap();
    assert!(matches!(previous.work, Work::Idle(Some(outcome)) if *outcome == failure));
    assert_eq!(
        previous.session.delegation().unwrap().assignment_number(),
        0
    );
    assert!(previous.session.live().context_breakdown().is_none());
    // The root saw the first Assignment running, but the Subagent's Session the Client loaded
    // already held the second. The first end is still queued and the second join will replay the
    // same lines.
    let listed = miso_client::ListedSubagent::of(&finished).expect("the Subagent is listed");
    assert_eq!(listed.assignment_number, 1);
    // As the Daemon sends it, with none of its live state.
    let mut finished = finished;
    *finished.live_mut() = Default::default();
    let snapshot = (lines.last().unwrap().seq, finished);
    let mut attached = Replicas::new(Snapshot::of(0, root, vec![listed]));
    miso_client::load_subagents(&mut attached, [snapshot]);
    attached
        .apply(
            id,
            Update::Live {
                after_seq: 0,
                change: assignments[0].1.clone(),
            },
        )
        .unwrap();
    let ahead = attached.subagents().next().unwrap();
    assert!(ahead.session.live().context_breakdown().is_none());
    for change in [assignments[1].0.clone(), assignments[1].1.clone()] {
        attached
            .apply(
                id,
                Update::Live {
                    after_seq: 0,
                    change,
                },
            )
            .unwrap();
        attached
            .apply(
                child_id,
                Update::Committed {
                    lines: lines.clone(),
                },
            )
            .unwrap();
    }
    let last = attached.subagents().next().unwrap();
    assert!(matches!(last.work, Work::Idle(Some(_))));
    assert_eq!(
        last.session
            .live()
            .context_breakdown()
            .unwrap()
            .model
            .to_string(),
        "openai/last"
    );

    // Both joins read the entire log after the child has finished its second Assignment.
    for (number, (start, end)) in assignments.into_iter().enumerate() {
        replicas
            .apply(
                id,
                Update::Live {
                    after_seq: 0,
                    change: start,
                },
            )
            .unwrap();
        replicas
            .apply(
                child_id,
                Update::Committed {
                    lines: lines.clone(),
                },
            )
            .unwrap();
        replicas
            .apply(
                id,
                Update::Live {
                    after_seq: 0,
                    change: end,
                },
            )
            .unwrap();
        let followed = replicas.subagents().next().unwrap();
        let details = followed.session.live().context_breakdown();
        if number == 0 {
            assert!(
                details.is_none(),
                "the first end does not describe the second Assignment"
            );
        } else {
            assert_eq!(details.unwrap().model.to_string(), "openai/last");
        }
    }
}

#[tokio::test]
async fn child_catch_up_sends_the_breakdown_at_join_before_later_usage() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let id = root.session().id();
    let children = ChildFeeds::default();
    let mut follow = follow_of(store.clone(), id, children.clone());
    follow.watch(root.attach(None).await.unwrap());
    let mut child = LiveSession::start_child(store, child_of(id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    report(&mut child, 31);
    follow.join(child_id);
    let mut replica = miso_core::replica::Replica::new(0, Session::default());
    let mut seen = read_until(&mut follow, child_lines).await;
    report(&mut child, 62);
    child.flush().await.unwrap();
    child.close().await.unwrap();
    for expected in [31, 62] {
        seen.extend(
            read_until(&mut follow, |message| {
                matches!(
                    message,
                    ServerMessage::SessionUpdate {
                        update: Update::Live {
                            change: LiveChange::ContextBreakdown(_),
                            ..
                        },
                        ..
                    }
                )
            })
            .await,
        );
        for message in seen.drain(..) {
            let ServerMessage::SessionUpdate { session_id, update } = message else {
                unreachable!()
            };
            assert_eq!(session_id, child_id);
            if let Update::Live { after_seq, .. } = &update {
                assert_eq!(*after_seq, replica.seq());
            }
            replica
                .apply(&SessionUpdate::try_from(update).unwrap())
                .unwrap();
        }
        let session = replica.session();
        assert_eq!(session.usage().last_call.unwrap().used, expected);
        assert_eq!(
            session.live().context_breakdown().unwrap().fill.used,
            expected
        );
    }
}

#[tokio::test]
async fn a_child_finished_before_join_matches_its_snapshot_after_lag() {
    use miso_client::{Gap, Replicas, Snapshot};

    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let mut root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let id = root.session().id();
    let children = ChildFeeds::default();
    let mut follow = follow_of(store.clone(), id, children.clone());
    follow.watch(root.attach(None).await.unwrap());
    let mut replicas = Replicas::new(Snapshot::of(0, root.session().clone(), vec![]));
    let mut child = LiveSession::start_child(store, child_of(id)).unwrap();
    let child_id = child.session().id();
    report(&mut child, 53);
    let outcome = miso_core::types::RunOutcome::Completed {
        response: "done".into(),
    };
    child.change(|draft| {
        draft
            .apply_decider(|s| s.settle_delegation(outcome.clone()))
            .unwrap()
    });
    let finished = child.session().clone();
    child.close().await.unwrap();
    root.change(|draft| {
        draft.emit(LiveChange::ChildStarted {
            session_id: child_id,
            delegation: finished.delegation().unwrap().clone(),
        });
        draft.emit(LiveChange::ChildEnded {
            session_id: child_id,
            outcome,
            context_breakdown: finished.assignment_breakdown(),
        });
    });
    for message in read_until(&mut follow, child_ended).await {
        let ServerMessage::SessionUpdate { session_id, update } = message else {
            unreachable!()
        };
        replicas.apply(session_id, update).unwrap();
    }
    let retained = replicas
        .subagents()
        .next()
        .unwrap()
        .session
        .live()
        .context_breakdown()
        .cloned();
    assert_eq!(retained.as_ref(), finished.live().context_breakdown());
    assert!(matches!(
        replicas.apply(id, Update::Lagged),
        Err(Gap::Lagged)
    ));
    children.retire(&finished);
    let snapshot = load(&mut follow, child_id).await.unwrap();
    assert_eq!(snapshot.context_breakdown, retained);
}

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
    let mut follow = follow_of(store.clone(), root_id, children.clone());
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
    running.close().await.unwrap();
    children.remove(child_id);
    announce(
        &mut root,
        LiveChange::ChildEnded {
            session_id: child_id,
            context_breakdown: None,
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
    running.close().await.unwrap();
    children.remove(child_id);
    announce(
        &mut root,
        LiveChange::ChildEnded {
            session_id: child_id,
            context_breakdown: None,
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
