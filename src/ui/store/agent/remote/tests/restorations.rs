//! Which Pending Restorations a store shows: its own Cancel's, its own rejected file reference's,
//! and the ones pending when it first attached.

use super::*;
use crate::protocol::Incoming;

/// What the restoration step would offer the Composer: the pinned root's pending restorations.
fn offered(store: &mut AgentStore) -> Vec<String> {
    let root = store.root().expect("pinned").clone();
    store.offer_restorations(root.id(), root.pending_restorations());
    store.take_restorations().text
}

/// A store attached to the Session `root`.
fn rig_on(root: Uuid) -> Rig {
    let mut session = Session::default();
    session.set_id_for_test(root);
    Rig::over(snapshot(session))
}

/// What every store following the Session receives.
fn broadcast(rigs: [&mut Rig; 2], update: &Update) {
    for rig in rigs {
        rig.update(update.clone());
    }
}

fn committed_restoration(restored: &RestoredUserTurn) -> Update {
    Update::Committed {
        lines: vec![line(1, restorations(std::slice::from_ref(restored)))],
    }
}

fn acknowledgements(rig: &Rig) -> usize {
    rig.calls()
        .iter()
        .filter(|call| {
            matches!(
                &call.call,
                ClientCall::Request(RequestParams {
                    action: Action::AcknowledgeRestoration { .. },
                    ..
                })
            )
        })
        .count()
}

#[test]
fn only_the_store_that_cancelled_offers_and_acknowledges_a_restoration() {
    let root = Uuid::new_v4();
    let (mut canceller, mut bystander) = (rig_on(root), rig_on(root));
    assert!(canceller.store.cancel(None));
    let cancel = canceller.calls()[0].id;
    let restored = restoration("steer left");

    broadcast(
        [&mut canceller, &mut bystander],
        &committed_restoration(&restored),
    );
    canceller.reply(
        cancel,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::Restored {
                turn_ids: vec![restored.turn_id],
            }),
        },
    );

    assert_eq!(offered(&mut canceller.store), ["steer left"]);
    assert!(offered(&mut bystander.store).is_empty());
    // The one that inserted it acknowledges it; the other has nothing to acknowledge.
    assert!(
        canceller
            .store
            .ack_restoration(root, vec![restored.turn_id])
    );
    assert_eq!(acknowledgements(&canceller), 1);
    assert_eq!(acknowledgements(&bystander), 0);
}

#[test]
fn a_restoration_whose_reply_comes_after_its_lines_is_still_the_cancellers() {
    let mut rig = Rig::new();
    assert!(rig.store.cancel(None));
    let cancel = rig.calls()[0].id;
    let restored = restoration("back to the draft");

    rig.commit(vec![line(1, restorations(std::slice::from_ref(&restored)))]);
    assert!(
        rig.session().pending_restorations().is_empty(),
        "not named yet"
    );
    rig.reply(
        cancel,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::Restored {
                turn_ids: vec![restored.turn_id],
            }),
        },
    );

    assert_eq!(offered(&mut rig.store), ["back to the draft"]);
}

#[test]
fn a_rejected_file_reference_returns_to_its_submitter_only() {
    let root = Uuid::new_v4();
    let (mut submitter, mut bystander) = (rig_on(root), rig_on(root));
    let submission = submitter
        .store
        .submit("read @missing.md".into(), SubmissionSource::Picker)
        .unwrap();
    // Accepted once enqueued, before its files are read.
    let call_id = submitter.calls()[0].id;
    submitter.reply(
        call_id,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::UserTurn),
        },
    );
    submitter.store.drain_replies();
    submitter.store.settle(submission);
    let restored = restoration("read @missing.md");

    broadcast(
        [&mut submitter, &mut bystander],
        &committed_restoration(&restored),
    );
    broadcast(
        [&mut submitter, &mut bystander],
        &Update::Live {
            after_seq: 1,
            change: LiveChange::PreparationFailed {
                submission_id: submission,
                failures: vec![PreparationFailure {
                    token: "@missing.md".into(),
                    reason: PreparationFailureReason::MissingFile,
                }],
            },
        },
    );

    assert_eq!(offered(&mut submitter.store), ["read @missing.md"]);
    assert!(offered(&mut bystander.store).is_empty());
}

#[test]
fn a_restoration_pending_at_the_first_attach_is_recovery_any_store_may_take() {
    let restored = restoration("recovered");
    let session = Session::default()
        .fold(&restorations(std::slice::from_ref(&restored)))
        .unwrap();
    let mut rig = Rig::over(snapshot(session));
    rig.store.pin_root();

    assert_eq!(offered(&mut rig.store), ["recovered"]);
    // Taken once.
    assert!(offered(&mut rig.store).is_empty());
}

#[test]
fn another_clients_restoration_is_not_recovery_after_a_later_snapshot() {
    let mut rig = Rig::new();
    let theirs = restoration("not mine");
    let with_it = Session::default()
        .fold(&restorations(std::slice::from_ref(&theirs)))
        .map(|mut session| {
            session.set_id_for_test(rig.root);
            session
        })
        .unwrap();

    rig.update(Update::Lagged);
    let attach = rig.calls()[0].id;
    rig.receive(answer(
        attach,
        ServerResult::Snapshot(Box::new(snapshot(with_it))),
    ));

    assert!(offered(&mut rig.store).is_empty());
}

#[test]
fn a_no_op_update_with_another_clients_restoration_pending_publishes_nothing() {
    // Enough recovered restorations that their vector has pointer identity (a small one is
    // compared by value, which would hide a rebuilt Session).
    let mine: Vec<RestoredUserTurn> = (0..100)
        .map(|n| restoration(&format!("mine {n}")))
        .collect();
    let session = Session::default().fold(&restorations(&mine)).unwrap();
    let mut rig = Rig::over(snapshot(session));
    let mut all = mine.clone();
    all.push(restoration("someone else's"));
    rig.commit(vec![line(1, restorations(&all))]);
    assert_eq!(rig.session().pending_restorations().len(), mine.len());
    let before = rig.session();

    // A line already folded, and a line that is not a message.
    rig.commit(vec![line(1, todos(&["other"]))]);
    rig.receive(Inbound::Malformed(
        ServerMessage::parse("not a message").unwrap_err(),
    ));

    assert!(before.same(&rig.session()));
}

#[test]
fn a_rejected_file_reference_is_still_the_submitters_after_an_unrelated_batch() {
    let mut rig = Rig::new();
    let submission = rig
        .store
        .submit("read @missing.md".into(), SubmissionSource::Picker)
        .unwrap();
    // Accepted once enqueued, before its files are read.
    let call_id = rig.calls()[0].id;
    rig.reply(
        call_id,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::UserTurn),
        },
    );
    rig.store.drain_replies();
    rig.store.settle(submission);
    let restored = restoration("read @missing.md");

    rig.commit(vec![line(1, restorations(std::slice::from_ref(&restored)))]);
    rig.commit(vec![line(2, todos(&["unrelated"]))]);
    rig.update(Update::Live {
        after_seq: 2,
        change: LiveChange::PreparationFailed {
            submission_id: submission,
            failures: vec![PreparationFailure {
                token: "@missing.md".into(),
                reason: PreparationFailureReason::MissingFile,
            }],
        },
    });

    assert_eq!(offered(&mut rig.store), ["read @missing.md"]);
}

#[test]
fn a_file_reference_rejected_at_once_is_offered_to_its_submitter_only() {
    let root = Uuid::new_v4();
    let (mut submitter, mut bystander) = (rig_on(root), rig_on(root));
    let submission = submitter
        .store
        .submit("read @/etc/hosts".into(), SubmissionSource::Picker)
        .unwrap();
    // The Agent writes the Pending User Turn and replies first; the rejection that follows is
    // written after the reply, then its PreparationFailed is sent.
    let call_id = submitter.calls()[0].id;
    submitter.reply(
        call_id,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::UserTurn),
        },
    );
    submitter.store.drain_replies();
    submitter.store.settle(submission);
    let restored = restoration("read @/etc/hosts");

    broadcast(
        [&mut submitter, &mut bystander],
        &Update::Committed {
            lines: vec![line(2, restorations(std::slice::from_ref(&restored)))],
        },
    );
    broadcast(
        [&mut submitter, &mut bystander],
        &Update::Live {
            after_seq: 2,
            change: LiveChange::PreparationFailed {
                submission_id: submission,
                failures: vec![PreparationFailure {
                    token: "@/etc/hosts".into(),
                    reason: PreparationFailureReason::OutsideWorkspace,
                }],
            },
        },
    );

    assert_eq!(offered(&mut submitter.store), ["read @/etc/hosts"]);
    assert!(offered(&mut bystander.store).is_empty());
}
