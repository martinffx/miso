//! The store puts a root together again from `turns` replies after it attaches again.

use super::*;

/// Makes the store attach again and answers with `snapshot`, then drains until the fake Daemon has
/// answered each `turns` call.
fn reattach(rig: &mut Rig, snapshot: Snapshot) {
    rig.update(Update::Lagged);
    let attach = rig.calls().last().expect("an attach").id;
    rig.receive(answer(attach, ServerResult::Snapshot(Box::new(snapshot))));
    for _ in 0..5 {
        rig.store.drain_inbound();
    }
    rig.store.pin_root();
}

#[test]
fn a_root_over_the_line_limit_opens() {
    let mut rig = Rig::new();
    // Each turn is near the size of a reply, so each comes in a reply of its own.
    let turns: Vec<_> = (0..3)
        .map(|n| {
            let summary = format!("{n}{}", "x".repeat(700 * 1024));
            miso_core::types::Turn::Summary(miso_core::types::SummaryTurn::for_test(
                Utc::now(),
                &summary,
            ))
        })
        .collect();
    let mut root = Session::with_turns_for_test(turns);
    root.set_id_for_test(rig.root);

    reattach(&mut rig, snapshot(root.clone()));

    let ids = |session: &Excerpt| session.turns().iter().map(|t| t.id()).collect::<Vec<_>>();
    assert_eq!(ids(&rig.session()), ids(&(&root).into()));
    let pages = rig
        .calls()
        .iter()
        .filter(|message| matches!(message.call, ClientCall::Turns(_)))
        .count();
    assert_eq!(pages, 3);
}

#[test]
fn a_restored_draft_is_still_offered_once() {
    let mut rig = Rig::new();
    let submission = rig
        .store
        .submit("read @missing.md".into(), SubmissionSource::Picker)
        .unwrap();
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
    // The Client missed that the files could not be read: the Snapshot it attaches to again has
    // both the restoration and the failure.
    let restored = restoration("read @missing.md");
    let mut failed = Session::default()
        .fold(&restorations(std::slice::from_ref(&restored)))
        .unwrap()
        .apply_live(&LiveChange::PreparationFailed {
            submission_id: submission,
            failures: vec![PreparationFailure {
                token: "@missing.md".into(),
                reason: PreparationFailureReason::MissingFile,
            }],
        });
    failed.set_id_for_test(rig.root);
    let attached = Snapshot::of(1, failed, Vec::new());
    let offered = |store: &mut AgentStore| {
        let root = store.root().expect("pinned").clone();
        store.offer_restorations(root.id(), root.pending_restorations());
        store.take_restorations().text
    };

    reattach(&mut rig, attached.clone());
    assert_eq!(offered(&mut rig.store), ["read @missing.md"]);
    reattach(&mut rig, attached);
    assert!(offered(&mut rig.store).is_empty());
}
