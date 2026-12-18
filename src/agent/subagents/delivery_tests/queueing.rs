//! What main's message becomes in a Subagent's Session: plain text, queued Ready in one commit,
//! so nothing in it is read as a File Reference and no crash leaves it half queued.

use super::restarting::stored_idle;
use super::*;
use crate::agent::todo::{TodoItem, TodoStatus};

#[tokio::test]
async fn held_messages_that_name_no_file_open_one_assignment_as_plain_text() {
    let mut rig = rig(4, vec![says("first"), says("second")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let (one, two) = (
        message("MSG-ONE upgrade @types/node"),
        message("MSG-TWO bump @latest"),
    );

    assert_eq!(deliver(&rig.handle, id, one.clone()).await, Delivery::Held);
    assert_eq!(deliver(&rig.handle, id, two.clone()).await, Delivery::Held);
    rig.handle.confirm(id, Confirmation::Imported);
    let (first, second) = (rig.settled(&one).await, rig.settled(&two).await);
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
        deliver(&rig.handle, id, message("MSG-STEER")).await,
        Delivery::Steered
    );
    open.send(()).unwrap();
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    assert_eq!(
        deliver(&rig.handle, id, message("MSG-START")).await,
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
        // The next Assignment is never in the log without the message that opened it.
        if session.delegation().unwrap().assignment_number() == 1 {
            assert!(
                session
                    .turns()
                    .iter()
                    .filter_map(|turn| turn.as_user())
                    .any(|turn| turn.text().contains("MSG-START")),
                "Assignment 1 without its message after {cut} bytes"
            );
        }
    }
    assert!(replayed > 0, "some prefix replayed");
}

/// Restarts a stored Subagent whose only Todo has `status`, and counts the Todos it ends with.
async fn todos_left_after_a_new_assignment(status: TodoStatus) -> usize {
    let mut rig = rig(4, vec![says("resumed")]);
    let todo = TodoItem {
        content: "check".into(),
        status,
    };
    let parent = rig.owner.delegating_session_id;
    let id = stored_idle(&rig.store, parent, "general", vec![todo]);
    rig.handle.set_context(context());
    let delivery = deliver(&rig.handle, id, message("MSG-NEXT")).await;
    assert_eq!(delivery, Delivery::Started);
    rig.finished().await.todos().len()
}

#[tokio::test]
async fn a_new_assignment_clears_a_finished_checklist() {
    assert_eq!(todos_left_after_a_new_assignment(TodoStatus::Done).await, 0);
}

#[tokio::test]
async fn a_new_assignment_keeps_an_open_checklist() {
    assert_eq!(
        todos_left_after_a_new_assignment(TodoStatus::InProgress).await,
        1
    );
}
