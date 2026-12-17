//! What main's message becomes in a Subagent's Session: plain text, queued Ready in one commit,
//! so nothing in it is read as a File Reference and no crash leaves it half queued.

use super::*;
use crate::agent::todo::{TodoItem, TodoStatus};

#[tokio::test]
async fn a_steering_message_that_names_no_file_is_answered_as_plain_text() {
    let (first, open) = says_after("first");
    let mut rig = rig(4, vec![first, says("second")]);
    let id = rig.spawn().await;
    rig.call_started().await;
    let text = "upgrade @types/node to @latest";

    let delivery = rig.handle.deliver(id, message(text)).await;
    open.send(()).unwrap();
    let ended = rig.finished().await;

    assert_eq!(delivery, Delivery::Steered);
    assert_eq!(response(&ended), "second");
    assert_eq!(rig.calls_made(), 2);
    assert!(rig.prompt(1).contains(text), "{}", rig.prompt(1));
}

#[tokio::test]
async fn held_messages_that_name_no_file_open_one_assignment_as_plain_text() {
    let mut rig = rig(4, vec![says("first"), says("second")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let (one, two) = (
        message("MSG-ONE upgrade @types/node"),
        message("MSG-TWO bump @latest"),
    );

    assert_eq!(rig.handle.deliver(id, one.clone()).await, Delivery::Held);
    assert_eq!(rig.handle.deliver(id, two.clone()).await, Delivery::Held);
    rig.handle.confirm(id, Confirmation::Imported);
    let (first, second) = (rig.settled(id, &one).await, rig.settled(id, &two).await);
    let ended = rig.finished().await;

    assert_eq!((first, second), (Ok(()), Ok(())));
    assert_eq!(response(&ended), "second");
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
    assert_eq!(rig.calls_made(), 2, "one call answers both");
    let prompt = rig.prompt(1);
    for expected in ["MSG-ONE upgrade @types/node", "MSG-TWO bump @latest"] {
        assert_eq!(prompt.matches(expected).count(), 1, "{expected}: {prompt}");
    }
    assert!(prompt.find("MSG-ONE").unwrap() < prompt.find("MSG-TWO").unwrap());
}

#[tokio::test]
async fn wherever_a_crash_cuts_the_log_no_message_is_left_half_queued() {
    let (first, open) = says_after("first");
    let mut rig = rig(4, vec![first, says("second"), says("third")]);
    let id = rig.spawn().await;
    rig.call_started().await;

    assert_eq!(
        rig.handle.deliver(id, message("MSG-STEER")).await,
        Delivery::Steered
    );
    open.send(()).unwrap();
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    assert_eq!(
        rig.handle.deliver(id, message("MSG-START")).await,
        Delivery::Started
    );
    rig.finished().await;

    let log = rig
        .store
        .child_log_path(rig.owner.delegating_session_id, id);
    let bytes = std::fs::read(&log).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut replayed = 0;
    for (cut, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'\n') {
        let prefix = dir.path().join(format!("cut-{cut}.jsonl"));
        std::fs::write(&prefix, &bytes[..=cut]).unwrap();
        let Some(session) = crate::session_store::log::replay_log(&prefix).unwrap() else {
            continue;
        };
        replayed += 1;
        assert_eq!(
            session.pending_user_turn_id(),
            None,
            "a Pending User Turn after {cut} bytes"
        );
    }
    assert!(replayed > 0, "some prefix replayed");
}

/// A Subagent that ended and was stored with one Todo of `status`, that this coordinator never held.
fn stored_idle_with_todo(store: &SessionStore, parent: Uuid, status: TodoStatus) -> Uuid {
    let mut session = Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "inspection".into(),
        ),
    );
    crate::agent::types::apply_decider(&mut session, |s| {
        s.replace_todos(vec![TodoItem {
            content: "check".into(),
            status,
        }])
    })
    .unwrap();
    crate::agent::types::apply_decider(&mut session, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "stored answer".into(),
        })
    })
    .unwrap();
    crate::session_store::log::seed_log(store, &session);
    session.id()
}

#[tokio::test]
async fn a_new_assignment_clears_a_finished_checklist_and_keeps_an_open_one() {
    for (status, todos) in [(TodoStatus::Done, 0), (TodoStatus::InProgress, 1)] {
        let mut rig = rig(4, vec![says("resumed")]);
        let id = stored_idle_with_todo(&rig.store, rig.owner.delegating_session_id, status);
        rig.handle.set_context(context());

        let delivery = rig.handle.deliver(id, message("MSG-NEXT")).await;
        let ended = rig.finished().await;

        assert_eq!(delivery, Delivery::Started);
        assert_eq!(ended.todos().len(), todos, "{status:?}");
    }
}
