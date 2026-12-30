//! Reopening a stored Subagent's Live Session.

use super::*;
use miso_core::types::CallSettings;

/// A Subagent launched with a model and a reasoning effort, holding one finished turn.
fn lasting_child(parent: Uuid) -> Session {
    use miso_core::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Effort};
    let metadata = DelegationMetadata::new(
        parent,
        "spawn-1".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect the code".into(),
        },
        "Inspection".into(),
    )
    .with_call_settings(&CallSettings {
        model: "openai/gpt-5.5".parse().unwrap(),
        reasoning_effort: Some(Effort::High),
    });
    Session::delegated_from(finalized_session("inspect"), metadata)
}

/// Starts `child`, lets it settle and closes it, as a Subagent whose loop has ended.
async fn finished_child(store: &SessionStore, child: &Session) {
    let mut live = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    live.change(|draft| {
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap()
    });
    live.close().await.unwrap();
}

#[tokio::test]
async fn reopening_a_subagent_keeps_its_turns_model_and_reasoning_effort() {
    use miso_core::types::Effort;
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = lasting_child(parent);
    finished_child(&store, &child).await;

    let mut live = LiveSession::reopen_child(store, parent, child.id()).unwrap();

    let reopened = live.session().clone();
    assert_eq!(reopened.turns(), child.turns());
    let delegation = reopened.delegation().unwrap();
    assert_eq!(delegation.model, Some("openai/gpt-5.5".parse().unwrap()));
    assert_eq!(delegation.reasoning_effort, Some(Effort::High));
    assert!(matches!(
        delegation.outcome(),
        Some(RunOutcome::Completed { .. })
    ));
    // It takes up where it was: the next Assignment opens, and is written after the old lines.
    live.change(|draft| draft.apply_decider(|s| s.open_assignment()).unwrap());
    assert_eq!(live.session().delegation().unwrap().assignment_number(), 1);
    live.flush().await.unwrap();
}

#[tokio::test]
async fn a_reopened_subagent_answers_a_retried_request_with_its_original_reply() {
    use miso_core::protocol::{Reply, ReplySender};
    use miso_core::types::event::Rejection;
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = lasting_child(parent);
    let request = Uuid::new_v4();
    let mut live = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    let (reply, _) = ReplySender::channel();
    assert!(live.begin_request(request, reply));
    live.record_rejection(Rejection::TurnMoved);
    live.finish_request();
    live.close().await.unwrap();

    let mut live = LiveSession::reopen_child(store, parent, child.id()).unwrap();

    let (retry, mut retried) = ReplySender::channel();
    assert!(!live.begin_request(request, retry), "the retry acts once");
    assert_eq!(
        retried.try_recv().unwrap(),
        Reply::Rejected {
            reason: Rejection::TurnMoved
        }
    );
}

#[test]
fn reopening_a_subagent_with_no_log_is_an_error_that_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let (parent, child) = (Uuid::new_v4(), Uuid::new_v4());

    let error = LiveSession::reopen_child(store.clone(), parent, child).unwrap_err();

    assert!(
        matches!(
            error,
            LiveSessionError::Store(SessionStoreError::NotFound { session_id, .. })
                if session_id == child
        ),
        "{error}"
    );
    assert!(!store.child_log_path(parent, child).exists());
}

#[tokio::test]
async fn reopening_a_subagent_another_process_holds_is_a_locked_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = lasting_child(parent);
    let _running = LiveSession::start_child(store.clone(), child.clone()).unwrap();

    let error = LiveSession::reopen_child(store, parent, child.id()).unwrap_err();

    assert!(
        matches!(error, LiveSessionError::Locked { session_id } if session_id == child.id()),
        "{error}"
    );
}

/// Writes `session` as a one-line log at `path`, wherever its kind says it belongs.
fn place_log(store: &SessionStore, path: &std::path::Path, session: &Session) {
    let (mut log, _) = SessionLog::open_writer(path, session.id(), store.origin()).unwrap();
    log.append(None, vec![created_event(store, session)])
        .unwrap();
    log.flush().unwrap();
}

#[test]
fn a_root_cannot_be_reopened_as_a_child_nor_a_child_of_another_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let root = finalized_session("root");
    place_log(&store, &store.child_log_path(parent, root.id()), &root);
    let stranger = lasting_child(Uuid::new_v4());
    place_log(
        &store,
        &store.child_log_path(parent, stranger.id()),
        &stranger,
    );

    for id in [root.id(), stranger.id()] {
        let error = LiveSession::reopen_child(store.clone(), parent, id).unwrap_err();
        assert!(
            matches!(
                &error,
                LiveSessionError::Store(SessionStoreError::Validation(message))
                    if message.contains("not a child of this root")
            ),
            "{error}"
        );
    }
}

#[test]
fn recovering_an_interrupted_second_assignment_carries_only_its_own_text() {
    use miso_core::types::{apply_response_text, apply_start_assistant_turn};
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let mut child = lasting_child(parent);
    // The first Assignment answered "done"; the second began, said part of an answer and was cut off.
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    apply_decider(&mut child, |s| s.open_assignment()).unwrap();
    apply_start_assistant_turn(&mut child).unwrap();
    apply_response_text(&mut child, "half of the second").unwrap();
    seed_record(&store, &record_for(child.clone(), Utc::now()));
    // A second Assignment that has said nothing yet carries nothing.
    let silent_parent = Uuid::new_v4();
    let mut silent = lasting_child(silent_parent);
    apply_decider(&mut silent, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    apply_decider(&mut silent, |s| s.open_assignment()).unwrap();
    seed_record(&store, &record_for(silent.clone(), Utc::now()));

    let recovered = recover_children_of(&store, parent).remove(0).session;
    let silent = recover_children_of(&store, silent_parent).remove(0).session;

    assert_eq!(
        recovered.delegation().unwrap().outcome(),
        Some(&RunOutcome::Interrupted {
            incomplete_response: "half of the second".into()
        })
    );
    assert_eq!(
        silent.delegation().unwrap().outcome(),
        Some(&RunOutcome::Interrupted {
            incomplete_response: String::new()
        })
    );
}

#[test]
fn recovering_a_second_assignment_settled_but_not_imported_absorbs_only_its_usage() {
    use miso_core::provider::types::{MicroUsd, TokenCounts};
    use miso_core::types::{CallCost, CallUsage, ContextFill};
    let usage = |input| CallUsage {
        tokens: TokenCounts {
            input,
            cached: 0,
            output: 0,
        },
        cost: CallCost::Billed(MicroUsd(input)),
        context: ContextFill {
            used: input,
            window: None,
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let mut root = finalized_session("root");
    let mut child = lasting_child(root.id());
    // The first Assignment worked and its result reached the root, which then crashed before it
    // imported the second Assignment's.
    apply_certain_decider(&mut child, |s| {
        s.record_usage(&"openai/gpt-a".parse().unwrap(), usage(100))
    });
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "first".into(),
        })
    })
    .unwrap();
    apply_certain_decider(&mut root, |s| s.import_child_result(&child));
    let before = root.usage().tokens.input;
    apply_decider(&mut child, |s| s.open_assignment()).unwrap();
    apply_certain_decider(&mut child, |s| {
        s.record_usage(&"openai/gpt-a".parse().unwrap(), usage(50))
    });
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "second".into(),
        })
    })
    .unwrap();
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    seed_record(&store, &record_for(child, Utc::now()));

    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(root.id())).unwrap();

    assert_eq!(live.session().usage().tokens.input, before + 50);
}
