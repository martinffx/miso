use super::*;
use miso_core::types::event::SessionField;
use miso_core::types::{TurnHeader, apply_decider};
use miso_core::types::{apply_certain_decider, apply_start_assistant_turn};

/// Recovers the children of a root with id `parent` as startup does: each unsettled child's
/// outcome is written to its own log. Returns what was decided for the children's logs and
/// the root.
fn recover_children_in_draft(
    store: &SessionStore,
    parent: Uuid,
) -> (Vec<(Uuid, Vec<SessionEvent>)>, SessionDraft) {
    let mut root = Session::default();
    root.set_id_for_test(parent);
    let mut draft = SessionDraft::new(root);
    let settled = recover_children_in(store, &mut draft).unwrap().settlements;
    write_child_settlements(store, parent, settled.clone()).unwrap();
    (settled, draft)
}

/// The children of `parent`, as read after recovery.
fn recover_children_of(store: &SessionStore, parent: Uuid) -> Vec<StoredSession> {
    recover_children_in_draft(store, parent);
    store.children(parent).unwrap()
}

#[test]
fn a_seeded_root_with_no_turns_resumes_as_a_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = Session::default();
    assert!(root.turns().is_empty());
    seed(&store, &root);
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(root.id())).unwrap();
    assert_eq!(live.session().id(), root.id());
}

#[test]
fn child_inspection_is_allowed_but_continue_uses_legacy_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = record_for(finalized_session("root"), Utc::now());
    let child = record_for(
        delegated(finalized_session("child"), root.id()),
        Utc::now() + Duration::seconds(10),
    );
    seed_record(&store, &root);
    seed_record(&store, &child);
    assert_eq!(store.read_child(root.id(), child.id()).unwrap(), child);
    assert_eq!(store.latest().unwrap(), Some(root.clone()));
    let live = LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap();
    let continued = live.session().clone();
    assert_eq!(continued.id(), root.id());
}

#[test]
fn child_resume_is_rejected_without_rewriting_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = record_for(delegated(finalized_session("child"), parent), Utc::now());
    seed_record(&store, &child);
    assert!(LiveSession::validate_startup(&store, StartupSessionMode::Resume(child.id())).is_err());
    assert!(
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(child.id())).is_err()
    );
    assert_eq!(store.read_child(parent, child.id()).unwrap(), child);
}

#[test]
fn child_recovery_preserves_history_and_terminal_outcomes_without_restarting() {
    use miso_core::types::RunOutcome;
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, tool_id) = awaiting_tool_response_session();
    let unfinished = record_for(delegated(unfinished, root.id()), Utc::now());
    let committed_turns: Vec<_> = unfinished.session.turns().iter().take(2).cloned().collect();
    let mut terminal = record_for(
        delegated(finalized_session("finished"), root.id()),
        Utc::now(),
    );
    apply_decider(&mut terminal.session, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    for record in [&root, &unfinished, &terminal] {
        seed_record(&store, record);
    }
    let live =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    let resumed = live.session().clone();
    drop(live);
    let recovered = store.read_child(root.id(), unfinished.id()).unwrap();
    assert!(matches!(
        recovered.session.delegation().unwrap().outcome().cloned(),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert_eq!(
        recovered
            .session
            .turns()
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>(),
        committed_turns
    );
    assert_eq!(
        recovered.session.tool_item_status(tool_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert_eq!(
        store.read_child(root.id(), terminal.id()).unwrap(),
        terminal
    );
    assert_eq!(
        resumed
            .turns()
            .iter()
            .take(root.session.turns().len())
            .collect::<Vec<_>>(),
        root.session.turns().iter().collect::<Vec<_>>()
    );
    assert_eq!(resumed.turns().len(), root.session.turns().len() + 2);
    let bytes = std::fs::read(store.child_log_path(root.id(), unfinished.id())).unwrap();
    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    assert_eq!(
        std::fs::read(store.child_log_path(root.id(), unfinished.id())).unwrap(),
        bytes
    );
}

#[test]
fn fresh_child_checkpoint_needs_no_human_turn_and_lookup_is_parent_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = runtime.session().clone();
    let child = delegated(session, parent);
    seed(&store, &child);
    let other_parent = Uuid::new_v4();
    let other = record_for(delegated(Session::new(), other_parent), Utc::now());
    seed_record(&store, &other);
    assert_eq!(
        store
            .children(parent)
            .unwrap()
            .into_iter()
            .map(|record| record.session)
            .collect::<Vec<_>>(),
        vec![child.clone()]
    );
    assert_eq!(store.latest().unwrap(), None);
    assert!(LiveSession::start_mode(store.clone(), StartupSessionMode::Continue).is_err());
    let recovered = recover_children_of(&store, parent);
    assert_eq!(recovered.len(), 1);
    assert!(recovered[0].session.turns().is_empty());
    assert!(recovered[0].session.delegation().unwrap().is_settled());
    assert_eq!(store.read_child(other_parent, other.id()).unwrap(), other);
    assert_eq!(
        recovered[0].session.delegation().unwrap().assignment,
        child.delegation().unwrap().assignment
    );
}

#[tokio::test]
async fn child_log_keeps_terminal_response_and_discards_uncommitted_streaming_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::new(), parent);
    let mut runtime = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    runtime.change(|draft| {
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
        let delta = draft.session().response_text_delta("uncommitted").unwrap();
        draft.stream(&delta).unwrap();
    });
    runtime.flush().await.unwrap();
    assert!(
        store
            .read_child(parent, child.id())
            .unwrap()
            .session
            .turns()
            .is_empty()
    );
    runtime.change(|draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(Default::default()));
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Failed {
                    error: "connection lost".into(),
                    incomplete_response: "uncommitted".into(),
                })
            })
            .unwrap();
    });
    runtime.flush().await.unwrap();
    let settled = runtime.session().clone();
    assert_eq!(
        store.read_child(parent, child.id()).unwrap().session,
        settled
    );
    assert_eq!(recover_children_of(&store, parent)[0].session, settled);
}

#[test]
fn startup_reconciles_child_outcomes_and_deduplicates_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(temp.path().to_path_buf(), project());
    let parent = record_for(finalized_session("launch"), Utc::now());
    let mut child = record_for(delegated(Session::new(), parent.id()), Utc::now());
    apply_decider(&mut child.session, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "child answer".into(),
        })
    })
    .unwrap();
    seed_record(&store, &parent);
    seed_record(&store, &child);
    for _ in 0..2 {
        let live = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()))
            .unwrap();
        let recovered = live.session().clone();
        let imported: Vec<_> = recovered
            .turns()
            .iter()
            .map(|turn| &**turn)
            .filter_map(|t| match t {
                Turn::DelegatedResult(t) => Some(t.attribution()),
                _ => None,
            })
            .collect();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].child_session_id, child.id());
        assert_eq!(
            imported[0].delivery,
            miso_core::types::ResultDeliveryState::Pending
        );
    }
    {
        let mut runtime =
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()))
                .unwrap();
        runtime.change(|draft| draft.apply_certain_decider(|s| s.select_child_results()));
    }
    let recovered = {
        let mut runtime =
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()))
                .unwrap();
        let recovered = runtime.session().clone();
        // The answer to it was cut off, so it stays on its way to the model.
        assert!(!recovered.has_pending_child_results());
        assert!(recovered.has_submitting_child_results());
        runtime.change(|draft| {
            draft.apply_certain_decider(Session::accept_child_results);
            // Answered, so that the next restart has nothing to send again.
            let started = draft.session().start_assistant_turn().unwrap();
            draft.stream(&started).unwrap();
            draft
                .apply_decider(|s| s.finalize_assistant_turn())
                .unwrap();
        });
        runtime.session().clone()
    };
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(parent.id())).unwrap();
    let accepted = live.session().clone();
    assert!(!accepted.has_pending_child_results());
    assert_eq!(accepted.turns(), recovered.turns());
}

#[test]
fn resume_tolerates_a_corrupt_sibling_session_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = record_for(finalized_session("root"), Utc::now());
    let child = record_for(delegated(Session::new(), root.id()), Utc::now());
    seed_record(&store, &root);
    seed_record(&store, &child);
    std::fs::write(store.session_path(Uuid::new_v4()), "{not-json").unwrap();

    // Resume succeeds and still recovers the valid child despite the corrupt sibling.
    let runtime =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    let resumed = runtime.session().clone();
    assert_eq!(resumed.id(), root.id());
    assert!(
        store
            .read_child(root.id(), child.id())
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .outcome()
            .cloned()
            .is_some()
    );

    // `--continue` skips the corrupt sibling too.
    assert_eq!(store.latest().unwrap().unwrap().id(), root.id());
}

#[test]
fn child_terminal_outcomes_survive_repeated_recovery_unchanged() {
    use miso_core::types::RunOutcome;
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let _runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    for outcome in [
        RunOutcome::Completed {
            response: "unable to solve".into(),
        },
        RunOutcome::Failed {
            error: "network".into(),
            incomplete_response: "partial".into(),
        },
        RunOutcome::Cancelled {
            incomplete_response: "partial".into(),
        },
        RunOutcome::Interrupted {
            incomplete_response: "partial".into(),
        },
    ] {
        let mut child = record_for(
            delegated(finalized_session("assignment"), parent),
            Utc::now(),
        );
        apply_decider(&mut child.session, |s| s.settle_delegation(outcome)).unwrap();
        seed_record(&store, &child);
        let bytes = std::fs::read(store.child_log_path(parent, child.id())).unwrap();
        recover_children_of(&store, parent);
        recover_children_of(&store, parent);
        assert_eq!(
            std::fs::read(store.child_log_path(parent, child.id())).unwrap(),
            bytes
        );
    }
}

#[tokio::test]
async fn todos_restore_on_continue_and_resume_without_history_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut records = Vec::new();
    for (index, label) in ["first", "second"].into_iter().enumerate() {
        let mut value = serde_json::to_value(finalized_session(label)).unwrap();
        value["todos"] = serde_json::json!([{"content": label, "status": "todo"}]);
        let session = Session::from_value_for_test(value).unwrap();
        let record = record_for(session, Utc::now() + Duration::seconds(index as i64));
        seed_record(&store, &record);
        records.push(record);
    }
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::Continue).unwrap();
    let continued = runtime.session().clone();
    assert_eq!(
        serde_json::to_value(&continued).unwrap()["todos"][0]["content"],
        "second"
    );
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(records[0].id())).unwrap();
    let resumed = live.session().clone();
    assert_eq!(
        serde_json::to_value(&resumed).unwrap()["todos"][0]["content"],
        "first"
    );
}

/// Moved from `loop_task/tests.rs`: this exercises `LiveSession::start`'s
/// recovery of an unfinished tool call (via `Session`'s public API), not
/// anything private to the agent loop.
#[test]
fn todo_recovery_keeps_current_state_without_replaying_unfinished_calls() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(state.path().to_path_buf(), project());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = runtime.session().clone();
    apply_decider(&mut session, |s| {
        s.replace_todos(
            serde_json::from_value(
                serde_json::json!([{"content": "saved", "status": "in_progress"}]),
            )
            .unwrap(),
        )
    })
    .unwrap();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("unfinished", "unfinished", "todo", r#"{"todos":[]}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            id,
            miso_core::tool::GateRequest::new(serde_json::json!({"todos": []})),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    apply_certain_decider(&mut session, |s| s.await_tool_response());
    seed(&store, &session);
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let recovered = live.session().clone();
    assert_eq!(recovered.todos(), session.todos());
    assert_eq!(
        recovered.tool_item_status(id),
        Some(ToolItemStatus::Interrupted)
    );
}

#[test]
fn an_unsettled_child_yields_child_settle_events_then_root_import_events() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = record_for(finalized_session("launch"), Utc::now());
    let child = record_for(
        delegated(finalized_session("assignment"), parent.id()),
        Utc::now(),
    );
    seed_record(&store, &parent);
    seed_record(&store, &child);

    let (recovery, draft) = recover_children_in_draft(&store, parent.id());

    assert_eq!(recovery.len(), 1);
    let (child_id, child_events) = &recovery[0];
    assert_eq!(*child_id, child.id());
    assert!(matches!(
        child_events.last(),
        Some(SessionEvent::SessionSet(SessionField::DelegationOutcome(
            RunOutcome::Interrupted { .. }
        )))
    ));
    assert!(matches!(
        draft.events(),
        [SessionEvent::TurnUpserted {
            turn: TurnHeader::DelegatedResult(_),
            ..
        }]
    ));
}

#[tokio::test]
async fn a_resumed_root_holds_its_stored_childrens_results_before_its_loop_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = record_for(finalized_session("root"), Utc::now());
    let mut child = record_for(
        delegated(finalized_session("finished"), root.id()),
        Utc::now(),
    );
    apply_decider(&mut child.session, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    seed_record(&store, &root);
    seed_record(&store, &child);
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(root.id())).unwrap();
    let mut follower = Follower::attach(&live).await;
    let listed: Vec<Uuid> = follower
        .session()
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().child_session_id),
            _ => None,
        })
        .collect();
    assert_eq!(listed, vec![child.id()]);
}

mod continued;
mod reopen;
mod scanned;
mod user_shell;
