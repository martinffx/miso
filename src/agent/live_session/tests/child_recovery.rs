use super::*;

#[test]
fn a_seeded_root_with_no_turns_resumes_as_a_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = Session::default();
    assert!(root.turns().is_empty());
    seed(&store, &root);
    let (_, view) = LiveSession::start_mode(store, StartupSessionMode::Resume(root.id())).unwrap();
    assert_eq!(view.observe().id(), root.id());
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
    store.write(&root).unwrap();
    store.write(&child).unwrap();
    assert_eq!(store.read_child(root.id(), child.id()).unwrap(), child);
    assert_eq!(store.latest().unwrap(), Some(root.clone()));
    let (_, continued_view) = LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap();
    let continued = continued_view.observe();
    assert_eq!(continued.id(), root.id());
}

#[test]
fn child_resume_is_rejected_without_rewriting_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = record_for(delegated(finalized_session("child"), parent), Utc::now());
    store.write(&child).unwrap();
    assert!(LiveSession::validate_startup(&store, StartupSessionMode::Resume(child.id())).is_err());
    assert!(
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(child.id())).is_err()
    );
    assert_eq!(store.read_child(parent, child.id()).unwrap(), child);
}

#[test]
fn child_recovery_preserves_history_and_terminal_outcomes_without_restarting() {
    use crate::agent::types::RunOutcome;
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
    terminal
        .session
        .settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
        .unwrap();
    for record in [&root, &unfinished, &terminal] {
        store.write(record).unwrap();
    }
    let (_, resumed_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    let resumed = resumed_view.observe();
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
    let bytes = std::fs::read(store.child_session_path(root.id(), unfinished.id())).unwrap();
    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    assert_eq!(
        std::fs::read(store.child_session_path(root.id(), unfinished.id())).unwrap(),
        bytes
    );
}

#[test]
fn fresh_child_checkpoint_needs_no_human_turn_and_lookup_is_parent_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = session_view.observe();
    let child = delegated(session, parent);
    seed(&store, &child);
    let other_parent = Uuid::new_v4();
    let other = record_for(delegated(Session::new(), other_parent), Utc::now());
    store.write(&other).unwrap();
    assert_eq!(
        store
            .children(parent)
            .unwrap()
            .into_iter()
            .map(|record| record.session)
            .collect::<Vec<_>>(),
        vec![child.clone()]
    );
    assert!(store.roots().unwrap().is_empty());
    assert_eq!(store.latest().unwrap(), None);
    assert!(LiveSession::start_mode(store.clone(), StartupSessionMode::Continue).is_err());
    let recovered = recover_children_in(&store, parent).unwrap();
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
async fn child_checkpoint_keeps_terminal_response_and_discards_uncommitted_streaming_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = session_view.observe();
    let mut child = delegated(session, parent);
    child.start_assistant_turn().unwrap();
    child.append_response_text("uncommitted");
    runtime.publish(&child);
    runtime.flush().await;
    assert!(
        store
            .read_child(parent, child.id())
            .unwrap()
            .session
            .turns()
            .is_empty()
    );
    child.interrupt_assistant_turn();
    child
        .settle_delegation(RunOutcome::Failed {
            error: "connection lost".into(),
            incomplete_response: "uncommitted".into(),
        })
        .unwrap();
    runtime.publish(&child);
    runtime.flush().await;
    assert_eq!(store.read_child(parent, child.id()).unwrap().session, child);
    assert_eq!(
        recover_children_in(&store, parent).unwrap()[0].session,
        child
    );
}

#[test]
fn startup_reconciles_child_outcomes_and_deduplicates_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(temp.path().to_path_buf(), project());
    let parent = record_for(finalized_session("launch"), Utc::now());
    let mut child = record_for(delegated(Session::new(), parent.id()), Utc::now());
    child
        .session
        .settle_delegation(RunOutcome::Completed {
            response: "child answer".into(),
        })
        .unwrap();
    store.write(&parent).unwrap();
    store.write(&child).unwrap();
    for _ in 0..2 {
        let (_, recovered_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()))
                .unwrap();
        let recovered = recovered_view.observe();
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
            crate::agent::types::ResultDeliveryState::Pending
        );
    }
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id())).unwrap();
    let mut session = session_view.observe();
    session.select_child_results(true);
    seed(&store, &session);
    let (_runtime, recovered_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id())).unwrap();
    let mut recovered = recovered_view.observe();
    assert!(recovered.has_pending_child_results());
    assert!(!recovered.has_submitting_child_results());
    recovered.select_child_results(true);
    recovered.accept_child_results();
    seed(&store, &recovered);
    let (_, accepted_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(parent.id())).unwrap();
    let accepted = accepted_view.observe();
    assert!(!accepted.has_pending_child_results());
    assert_eq!(accepted.turns(), recovered.turns());
}

#[test]
fn resume_tolerates_a_corrupt_sibling_session_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = record_for(finalized_session("root"), Utc::now());
    let child = record_for(delegated(Session::new(), root.id()), Utc::now());
    store.write(&root).unwrap();
    store.write(&child).unwrap();
    std::fs::write(store.session_path(Uuid::new_v4()), "{not-json").unwrap();

    // Resume succeeds and still recovers the valid child despite the corrupt sibling.
    let (_runtime, resumed_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    let resumed = resumed_view.observe();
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

    // records() outside the children() path is unaffected: a corrupt file still
    // fails a root-level scan.
    assert!(store.roots().is_err());
}

#[test]
fn child_terminal_outcomes_survive_repeated_recovery_unchanged() {
    use crate::agent::types::RunOutcome;
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let (_runtime, _) = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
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
        child.session.settle_delegation(outcome).unwrap();
        store.write(&child).unwrap();
        let bytes = std::fs::read(store.child_session_path(parent, child.id())).unwrap();
        recover_children_in(&store, parent).unwrap();
        recover_children_in(&store, parent).unwrap();
        assert_eq!(
            std::fs::read(store.child_session_path(parent, child.id())).unwrap(),
            bytes
        );
    }
}

#[test]
fn todos_restore_on_continue_and_resume_without_history_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut records = Vec::new();
    for (index, label) in ["first", "second"].into_iter().enumerate() {
        let mut value = serde_json::to_value(finalized_session(label)).unwrap();
        value["todos"] = serde_json::json!([{"content": label, "status": "todo"}]);
        let session = Session::from_value_for_test(value).unwrap();
        let record = record_for(session, Utc::now() + Duration::seconds(index as i64));
        store.write(&record).unwrap();
        records.push(record);
    }
    let (mut runtime, continued_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Continue).unwrap();
    let continued = continued_view.observe();
    assert_eq!(
        serde_json::to_value(&continued).unwrap()["todos"][0]["content"],
        "second"
    );
    let (_, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(records[0].id())).unwrap();
    let resumed = resumed_view.observe();
    assert_eq!(
        serde_json::to_value(&resumed).unwrap()["todos"][0]["content"],
        "first"
    );
    let new_session = runtime.begin_new_session(CallSettings::default());
    assert_eq!(
        serde_json::to_value(new_session).unwrap()["todos"],
        serde_json::json!([])
    );
    assert_eq!(
        runtime.store().read(records[1].id()).unwrap().session,
        continued
    );
}

/// Moved from `loop_task/tests.rs`: this exercises `LiveSession::start`'s
/// recovery of an unfinished tool call (via `Session`'s public API), not
/// anything private to the agent loop.
#[test]
fn todo_recovery_keeps_current_state_without_replaying_unfinished_calls() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(state.path().to_path_buf(), project());
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    session
        .replace_todos(
            serde_json::from_value(
                serde_json::json!([{"content": "saved", "status": "in_progress"}]),
            )
            .unwrap(),
        )
        .unwrap();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("unfinished", "unfinished", "todo", r#"{"todos":[]}"#)
        .unwrap();
    session
        .prepare_provider_tool(
            id,
            crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
        )
        .unwrap();
    session.start_provider_tool_item(id).unwrap();
    session.await_tool_response();
    seed(&store, &session);
    let (_, recovered_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let recovered = recovered_view.observe();
    assert_eq!(recovered.todos(), session.todos());
    assert_eq!(
        recovered.tool_item_status(id),
        Some(ToolItemStatus::Interrupted)
    );
}
