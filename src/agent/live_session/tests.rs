use super::*;
use crate::agent::types::{
    AssistantTurn, Item, RestoredUserTurn, ToolItem, ToolItemOrigin, ToolItemStatus, Turn,
    TurnStatus, UserMessage, UserTurnStatus,
};
use crate::project::Project;
use chrono::Duration;
use std::path::Path;
use std::sync::Arc;

fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

fn finalized_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text("done");
    session.finalize_assistant_turn().unwrap();
    session
}

fn awaiting_tool_response_session() -> (Session, crate::agent::types::ItemId) {
    let mut session = finalized_session("first");
    let tool_id = Uuid::new_v4();
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            Utc::now(),
            vec![Item::Tool(
                ToolItem::fixture("approval", "Need approval?", ToolItemStatus::Pending, None)
                    .with_id(tool_id),
            )],
        )));
    (session, tool_id)
}

fn submitting_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let _ = session.select_ready_user_turns();
    session
}

fn submitting_with_pending_session(submitting_text: &str, pending_text: &str) -> Session {
    let mut session = Session::default();
    let submitting = session
        .create_pending_user_turn(UserMessage::new(submitting_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(submitting);
    let _ = session.select_ready_user_turns();
    let pending = session
        .create_pending_user_turn(UserMessage::new(pending_text))
        .unwrap();
    assert_ne!(submitting, pending);
    session
}

fn record_for(session: Session, updated_at: DateTime<Utc>) -> SessionRecord {
    SessionRecord::new(
        crate::session_store::test_origin(),
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

/// Seeds a record through the store, the way a previous run would have left it.
fn seed(store: &SessionStore, session: &Session) {
    store
        .write(&record_for(session.clone(), Utc::now()))
        .unwrap();
}

fn delegated(session: Session, parent: Uuid) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    Session::delegated_from(
        session,
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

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

#[test]
fn start_new_does_not_create_session_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());

    let (_runtime, session_view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let session = session_view.observe();

    assert!(session.turns().is_empty());
    assert!(!dir.path().join("sessions").exists());
}

#[test]
fn continue_loads_latest_session_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let older = record_for(finalized_session("older"), Utc::now());
    let newer = record_for(
        finalized_session("newer"),
        Utc::now() + Duration::seconds(10),
    );
    store.write(&older).unwrap();
    store.write(&newer).unwrap();

    let (_runtime, session_view) =
        LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap();
    let session = session_view.observe();

    assert_eq!(session.id(), newer.id());
}

#[test]
fn continue_rewrites_stored_submitting_user_turn_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let session = submitting_session("submitting");
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, session_view) =
        LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap();
    let session = session_view.observe();

    assert_eq!(session.submitting_user_turn_id(), None);
    assert_eq!(
        user_turn_status(&session.turns()[0]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn continue_without_stored_session_returns_project_scoped_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());

    let err = LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap_err();

    assert!(matches!(
        err,
        LiveSessionError::NoStoredSessionForWorkspaceRoot { .. }
    ));
    assert!(err.to_string().contains("/tmp/projects/miso"), "{err}");
}

#[test]
fn resume_rewrites_stored_submitting_user_turn_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let session = submitting_session("submitting");
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    assert_eq!(resumed.submitting_user_turn_id(), None);
    assert_eq!(
        user_turn_status(&resumed.turns()[0]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn resume_preserves_stored_submitting_and_pending_turns() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let session = submitting_with_pending_session("submitting", "pending");
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    assert_eq!(resumed.submitting_user_turn_id(), None);
    assert_eq!(
        user_turn_status(&resumed.turns()[0]),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(
        user_turn_text(&resumed.turns()[0]).as_deref(),
        Some("submitting")
    );
    assert_eq!(
        user_turn_text(&resumed.turns()[1]).as_deref(),
        Some("pending")
    );
    assert_eq!(resumed.turns().len(), 2);
}

#[test]
fn resume_checkpoints_materializing_removal_and_exposes_restoration() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("retry @\"missing file.txt\" explicitly"))
        .unwrap();
    session
        .append_to_user_turn(turn_id, UserMessage::new("keep this too"))
        .unwrap();
    session.start_user_turn_materialization(turn_id).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    assert!(resumed.turns().is_empty());
    assert_eq!(
        resumed
            .pending_restorations()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        vec![RestoredUserTurn {
            turn_id,
            items: vec![
                "retry @\"missing file.txt\" explicitly".to_string(),
                "keep this too".to_string(),
            ],
        }]
    );
    assert!(store.read(record.id()).unwrap().session.turns().is_empty());
}

#[test]
fn recovery_text_survives_restart_before_ui_receives_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let id = session
        .create_pending_user_turn(UserMessage::new("recover @missing.txt"))
        .unwrap();
    session.start_user_turn_materialization(id).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();
    let _ =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let (_, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();
    assert!(
        !resumed.pending_restorations().is_empty(),
        "cleanup must retain a durable restoration copy"
    );
}

#[test]
fn restoration_acknowledgment_is_durable_idempotent_and_session_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("restore me"))
        .unwrap();
    session.reject_user_turn(turn_id).unwrap();
    seed(&store, &session);
    let original = session.id();
    store.read(original).unwrap();
    let other = runtime.begin_new_session(CallSettings::default());
    // The UI acknowledges a batch of the earlier Session after /clear. It was a turnless
    // root, so nothing is left to resume once the restorations are acknowledged.
    runtime
        .acknowledge_restorations(original, &[turn_id])
        .unwrap();
    runtime
        .acknowledge_restorations(original, &[turn_id])
        .unwrap();
    assert!(
        matches!(
            store.read(original),
            Err(SessionStoreError::NotFound { .. })
        ),
        "an acknowledged turnless root must not stay resumable"
    );
    assert_ne!(other.id(), original);
    // The live Session's acknowledgment goes through `update` and is saved with its turns.
    let id = other.id();
    let other_id = runtime.update(|session| {
        add_finished_user_turn(session, "kept");
        let rejected = session
            .create_pending_user_turn(UserMessage::new("other text"))
            .unwrap();
        session.reject_user_turn(rejected).unwrap();
        rejected
    });
    runtime.acknowledge_restorations(id, &[other_id]).unwrap();
    assert!(runtime.session().pending_restorations().is_empty());
    drop(runtime);
    let (_, resumed_view) = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    let resumed = resumed_view.observe();
    assert!(resumed.pending_restorations().is_empty());
    assert_eq!(resumed.turns().len(), 1);
}

#[test]
fn failed_restoration_acknowledgment_for_an_earlier_session_keeps_the_record_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("restore me"))
        .unwrap();
    session.reject_user_turn(turn_id).unwrap();
    seed(&store, &session);
    let id = session.id();
    runtime.begin_new_session(CallSettings::default());
    let original_path = store.session_path(id);
    // Preserve the record at a backup path and force the atomic replace to fail.
    let backup = original_path.with_extension("backup");
    std::fs::rename(&original_path, &backup).unwrap();
    std::fs::create_dir(&original_path).unwrap();
    assert!(runtime.acknowledge_restorations(id, &[turn_id]).is_err());
    let durable: SessionRecord = serde_json::from_slice(&std::fs::read(backup).unwrap()).unwrap();
    assert_eq!(
        durable.session.pending_restorations(),
        session.pending_restorations()
    );
}

#[test]
fn resume_keeps_submitting_turns_distinct_and_ready_snapshots_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(first).unwrap();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    session.mark_user_turn_ready(second).unwrap();
    assert_eq!(session.select_ready_user_turns(), vec![first, second]);
    let snapshotted = session
        .create_pending_user_turn(UserMessage::new("snapshotted"))
        .unwrap();
    session
        .start_user_turn_materialization(snapshotted)
        .unwrap();
    session
        .attach_user_turn_snapshots(
            snapshotted,
            vec![
                ToolItem::fixture(
                    "read",
                    r#"{"path":"notes.txt","offset":1,"limit":2000}"#,
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "1:durable".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::user_context("user_read_1")),
            ],
        )
        .unwrap();
    let ready_before = serde_json::to_vec(&session.turns()[2]).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    assert_eq!(resumed.turns().len(), 3);
    assert_eq!(
        user_turn_text(&resumed.turns()[0]).as_deref(),
        Some("first")
    );
    assert_eq!(
        user_turn_text(&resumed.turns()[1]).as_deref(),
        Some("second")
    );
    assert_eq!(
        user_turn_status(&resumed.turns()[0]),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(
        user_turn_status(&resumed.turns()[1]),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(
        serde_json::to_vec(&resumed.turns()[2]).unwrap(),
        ready_before
    );
}

#[tokio::test]
async fn the_saver_creates_the_record_on_first_boundary_and_preserves_created_at() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();

    runtime.publish(&session);
    runtime.flush().await;
    let first = store.read(session.id()).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    session.set_model("openai/other/model".parse().unwrap());
    runtime.publish(&session);
    runtime.flush().await;
    let second = store.read(session.id()).unwrap();

    assert_eq!(first.created_at, second.created_at);
    assert!(second.updated_at >= first.updated_at);
}

#[tokio::test]
async fn a_saved_resumed_session_keeps_the_stored_origin() {
    let dir = tempfile::tempdir().unwrap();
    let writer = SessionStore::for_test(dir.path().to_path_buf(), project());
    let session = finalized_session("hello");
    seed(&writer, &session);
    let handle_origin = crate::project::SessionOrigin::new(
        "/tmp/projects/miso".into(),
        "/tmp/projects/miso/sub".into(),
    )
    .unwrap();
    assert_ne!(handle_origin, crate::session_store::test_origin());
    let store = SessionStore::new(dir.path().to_path_buf(), project(), handle_origin.clone());
    let (origin, target) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(session.id())).unwrap();
    // The Live Session's store carries the origin the record resolved to.
    let store = SessionStore::new(dir.path().to_path_buf(), project(), origin);
    let (mut runtime, view) = LiveSession::start(store.clone(), target.session).unwrap();
    let mut resumed = view.observe();
    resumed.set_model("openai/other/model".parse().unwrap());

    runtime.publish(&resumed);
    runtime.flush().await;

    assert_eq!(
        store.read(session.id()).unwrap().origin,
        crate::session_store::test_origin()
    );
}

#[test]
fn begin_new_session_resets_active_record_and_preserves_requested_settings() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, _) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();

    let session = runtime.begin_new_session(CallSettings::with_model(
        "openrouter/custom/model".parse().unwrap(),
    ));

    assert_eq!(
        session.settings().model,
        "openrouter/custom/model".parse().unwrap()
    );
}

#[test]
fn resume_interrupts_stored_awaiting_tool_response_turn_and_cancels_open_tools() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (session, tool_id) = awaiting_tool_response_session();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    let Turn::Assistant(assistant) = resumed.turns().back().map(|turn| &**turn).unwrap() else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert_eq!(
        resumed.tool_item_status(tool_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[test]
fn resume_interrupts_stale_shell_calls_and_cancels_other_open_tools() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let shell_id = Uuid::new_v4();
    let other_id = Uuid::new_v4();
    let session = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::AwaitingToolResponse,
        Utc::now(),
        vec![
            Item::Tool(
                ToolItem::fixture_gated(
                    "shell",
                    "pwd",
                    ToolItemStatus::AwaitingApproval,
                    serde_json::json!({"command":"pwd"}),
                    crate::tool::ApprovalRequest {
                        shell: None,
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    },
                )
                .with_id(shell_id)
                .with_origin(ToolItemOrigin::provider("fc_shell", "call_shell")),
            ),
            Item::Tool(
                ToolItem::fixture("approval", "Need approval?", ToolItemStatus::Pending, None)
                    .with_id(other_id),
            ),
        ],
    ))]);
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    assert_eq!(
        resumed.tool_item_status(shell_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert_eq!(
        resumed.tool_item_status(other_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[test]
fn resume_interrupts_every_stale_shell_state_with_a_structured_result() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let shell_ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let session = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::AwaitingToolResponse,
        Utc::now(),
        [
            ToolItemStatus::AwaitingApproval,
            ToolItemStatus::Approved,
            ToolItemStatus::Running,
        ]
        .into_iter()
        .zip(shell_ids)
        .enumerate()
        .map(|(index, (status, id))| {
            let arguments = serde_json::json!({"command":"pwd"});
            let approval = crate::tool::ApprovalRequest {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({}),
            };
            let item = match status {
                ToolItemStatus::Running => {
                    ToolItem::fixture("shell", r#"{"command":"pwd"}"#, status, None)
                        .with_gate(arguments, approval)
                }
                _ => ToolItem::fixture_gated(
                    "shell",
                    r#"{"command":"pwd"}"#,
                    status,
                    arguments,
                    approval,
                ),
            };
            Item::Tool(item.with_id(id).with_origin(ToolItemOrigin::provider(
                format!("fc_shell_{index}"),
                format!("call_shell_{index}"),
            )))
        })
        .collect(),
    ))]);
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    for (index, shell_id) in shell_ids.into_iter().enumerate() {
        let expected = if index == 2 {
            ToolItemStatus::Interrupted
        } else {
            ToolItemStatus::Cancelled
        };
        assert_eq!(resumed.tool_item_status(shell_id), Some(expected));
    }
    resumed.assert_round_trips_for_test();
}

#[test]
fn persist_and_recover_streaming_tool_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    session.start_assistant_turn().unwrap();
    let tool_id = session
        .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
        .unwrap();

    seed(&store, &session);
    let (_, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let resumed = resumed_view.observe();

    let Turn::Assistant(assistant) = resumed.turns().back().map(|turn| &**turn).unwrap() else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert_eq!(
        resumed.tool_item_status(tool_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[tokio::test]
async fn the_saver_drops_streaming_text_but_retains_tool_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    session.start_assistant_turn().unwrap();
    session.append_response_text("non-durable token");
    session
        .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
        .unwrap();

    runtime.publish(&session);
    runtime.flush().await;
    let stored = store.read(session.id()).unwrap();

    let Turn::Assistant(assistant) = stored.session.turns().back().map(|turn| &**turn).unwrap()
    else {
        panic!("expected assistant turn");
    };
    assert!(
        assistant
            .items()
            .iter()
            .all(|item| matches!(&**item, Item::Tool(_)))
    );
}

fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

fn user_turn_text(turn: &Turn) -> Option<String> {
    turn.as_user().map(|user| user.text())
}

fn new_live() -> (tempfile::TempDir, LiveSession, SessionView) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let (live, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    (dir, live, view)
}

#[test]
fn observe_returns_the_latest_published_session_after_a_burst() {
    let (_dir, mut live, view) = new_live();
    for index in 0..25 {
        live.update(|session| session.set_model(format!("openai/model/{index}").parse().unwrap()));
    }
    let observed = view.observe();
    assert_eq!(observed.settings().model.model(), "model/24");
    assert_eq!(observed, *live.session());
}

fn progress() -> crate::tool::context::ToolProgress {
    crate::tool::context::ToolProgress {
        text: "working".into(),
        data: None,
    }
}

/// Whether a subscriber registered now would be woken by a publish.
fn subscribe(live: &LiveSession) -> watch::Receiver<Session> {
    live.published.subscribe()
}

#[test]
fn a_real_change_publishes_exactly_once() {
    let (_dir, mut live, view) = new_live();
    let mut woken = subscribe(&live);
    let before = view.observe();
    live.update(|session| {
        session.set_model("openai/a/b".parse().unwrap());
        session.set_model("openai/c/d".parse().unwrap());
    });
    assert!(woken.has_changed().unwrap());
    woken.borrow_and_update();
    assert!(!woken.has_changed().unwrap(), "one publish per update call");
    let after = view.observe();
    assert!(!before.same(&after));
    assert_eq!(after.settings().model.model(), "c/d");
}

#[test]
fn a_no_op_update_publishes_nothing() {
    let (_dir, mut live, view) = new_live();
    let woken = subscribe(&live);
    let before = view.observe();
    live.update(|_| {});
    let mode = live.session().live().mode().to_string();
    live.update(|session| session.live_mut().set_mode(&mode));
    assert!(!woken.has_changed().unwrap());
    assert!(before.same(&view.observe()));
}

#[tokio::test]
async fn no_op_updates_write_nothing_more() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    wait_for_writes(&live, 1).await;
    for _ in 0..10 {
        live.update(|_| {});
    }
    live.flush().await;
    assert_eq!(live.write_count(), 1);
}

#[test]
fn an_update_returning_err_without_a_change_publishes_nothing() {
    let (_dir, mut live, view) = new_live();
    let woken = subscribe(&live);
    let before = view.observe();
    let result: Result<(), &str> = live.update(|_| Err("nothing applied"));
    assert!(result.is_err());
    assert!(!woken.has_changed().unwrap());
    assert!(before.same(&view.observe()));
}

#[test]
fn an_update_returning_err_after_a_partial_change_still_publishes() {
    let (_dir, mut live, view) = new_live();
    let result: Result<(), &str> = live.update(|session| {
        session.set_model("openai/a/b".parse().unwrap());
        Err("failed after a step")
    });
    assert!(result.is_err());
    assert_eq!(view.observe().settings().model.model(), "a/b");
}

#[test]
fn a_live_only_change_publishes() {
    let (_dir, mut live, view) = new_live();
    let before = view.observe();
    let id = Uuid::new_v4();
    live.update(|session| session.live_mut().set_tool_progress(id, progress()));
    assert!(!before.same(&view.observe()));
}

#[tokio::test]
async fn live_state_is_never_written_to_the_record() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("hi"))
            .unwrap()
    });
    live.update(|session| session.live_mut().set_mode("plan-mode"));
    let session = live.session().clone();
    assert_eq!(session.live().mode(), "plan-mode");
    live.flush().await;
    let stored = live.store().read(session.id()).unwrap().session;
    assert_eq!(stored.live().mode(), "");
    assert!(
        !serde_json::to_string(&session)
            .unwrap()
            .contains("revision")
    );
}

#[tokio::test]
async fn wait_for_resolves_when_the_predicate_becomes_true() {
    let (_dir, mut live, mut view) = new_live();
    let waiter = tokio::spawn(async move {
        let held = view
            .wait_for(|session| session.settings().model.model() == "model/3")
            .await;
        (held, view.observe().settings().model.model().to_string())
    });
    for index in 1..=3 {
        tokio::task::yield_now().await;
        live.update(|session| session.set_model(format!("openai/model/{index}").parse().unwrap()));
    }
    let (held, model) = tokio::time::timeout(std::time::Duration::from_secs(3), waiter)
        .await
        .expect("wait_for resolves")
        .unwrap();
    assert!(held);
    assert_eq!(model, "model/3");
}

#[tokio::test]
async fn closed_resolves_when_the_last_view_is_dropped() {
    let (_dir, live, view) = new_live();
    let second = view.clone();
    let closed = tokio::spawn(async move {
        live.closed().await;
        live
    });
    drop(view);
    tokio::task::yield_now().await;
    assert!(!closed.is_finished(), "one view is still held");
    drop(second);
    let live = tokio::time::timeout(std::time::Duration::from_secs(3), closed)
        .await
        .expect("closed resolves once every view is dropped")
        .unwrap();
    drop(live);
}

#[test]
fn view_reports_closed_once_the_live_session_is_gone() {
    let (_dir, live, view) = new_live();
    assert!(!view.is_closed());
    drop(live);
    assert!(view.is_closed());
}

#[test]
fn start_child_creates_and_persists_the_child_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let (live, view) = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    assert_eq!(store.read_child(parent, child.id()).unwrap().session, child);
    assert_eq!(view.observe(), child);
    assert_eq!(live.session(), &child);
}

#[test]
fn begin_new_session_publishes_the_fresh_session() {
    let (_dir, mut live, view) = new_live();
    let old_id = view.observe().id();
    let fresh = live.begin_new_session(CallSettings::with_model(
        "openai/custom/model".parse().unwrap(),
    ));
    let observed = view.observe();
    assert_ne!(observed.id(), old_id);
    assert_eq!(observed.id(), fresh.id());
}

#[tokio::test]
async fn wait_for_reports_false_when_the_live_session_is_dropped_first() {
    let (_dir, live, mut view) = new_live();
    drop(live);
    assert!(!view.wait_for(|session| session.turns().len() > 5).await);
}

// Saver

const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

fn add_finished_user_turn(session: &mut Session, text: &str) {
    let id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    session.mark_user_turn_ready(id).unwrap();
    let selected = session.select_ready_user_turns();
    session.mark_submitting_user_turns_done(&selected).unwrap();
}

async fn wait_for_writes(live: &LiveSession, writes: u64) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while live.write_count() < writes {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {writes} writes, saw {}", live.write_count()));
}

#[tokio::test]
async fn text_delta_publishes_do_not_write() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    wait_for_writes(&live, 1).await;
    live.update(|session| session.start_assistant_turn().unwrap());
    for _ in 0..40 {
        live.update(|session| session.append_response_text("delta "));
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 1, "streamed text is not durable");

    live.update(|session| session.finalize_assistant_turn().unwrap());
    wait_for_writes(&live, 2).await;
    let stored = live.store().read(live.session().id()).unwrap().session;
    assert_eq!(stored.turns().len(), 2);
}

#[tokio::test]
async fn a_durable_change_writes_exactly_once() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    wait_for_writes(&live, 1).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 1);
    let stored = live.store().read(live.session().id()).unwrap().session;
    assert_eq!(stored.turns().len(), 1);
}

#[tokio::test]
async fn a_burst_of_changes_coalesces_into_fewer_writes() {
    let (_dir, mut live, _view) = new_live();
    for index in 0..20 {
        live.update(|session| add_finished_user_turn(session, &format!("turn {index}")));
    }
    wait_for_writes(&live, 1).await;
    tokio::time::sleep(SETTLE).await;
    let id = live.session().id();
    assert!(live.write_count() < 20, "saw {} writes", live.write_count());
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 20);
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_write_is_retried_on_the_next_change() {
    let (dir, mut live, _view) = new_live();
    let id = live.session().id();
    let path = live.store().session_path(id);
    // A symlink at the record path makes every write fail.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "x").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    live.update(|session| add_finished_user_turn(session, "first"));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 0, "the write failed");

    std::fs::remove_file(&path).unwrap();
    live.update(|session| add_finished_user_turn(session, "second"));
    wait_for_writes(&live, 1).await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 2);
}

#[tokio::test]
async fn drop_writes_the_last_published_session() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| add_finished_user_turn(session, "unsaved"));
    drop(live);
    let stored = store.read(id).unwrap().session;
    let Turn::User(user) = &*stored.turns()[0] else {
        panic!("expected a user turn")
    };
    assert_eq!(user.items().len(), 1);
}

#[test]
fn drop_writes_without_a_runtime() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| add_finished_user_turn(session, "unsaved"));
    drop(live);
    let stored = store.read(id).unwrap().session;
    let Turn::User(user) = &*stored.turns()[0] else {
        panic!("expected a user turn")
    };
    assert_eq!(user.items().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drop_during_an_in_flight_save_leaves_a_readable_newest_record() {
    for round in 0..30u64 {
        let (_dir, mut live, _view) = new_live();
        let id = live.session().id();
        let store = live.store().clone();
        live.update(|session| add_finished_user_turn(session, "first"));
        tokio::time::sleep(std::time::Duration::from_micros(round * 100)).await;
        live.update(|session| add_finished_user_turn(session, "second"));
        drop(live);
        assert_eq!(store.read(id).unwrap().session.turns().len(), 2);
    }
}

#[tokio::test]
async fn a_session_with_no_turns_is_never_written() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| session.set_model("openai/a/b".parse().unwrap()));
    live.begin_new_session(CallSettings::with_model("openai/c/d".parse().unwrap()));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 0);
    drop(live);
    assert!(store.read(id).is_err());
    assert!(store.latest().unwrap().is_none());
}

#[tokio::test]
async fn closed_still_resolves_while_the_saver_runs() {
    let (_dir, mut live, view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    let waiter = tokio::spawn(async move {
        live.closed().await;
        live
    });
    tokio::task::yield_now().await;
    drop(view);
    let live = tokio::time::timeout(std::time::Duration::from_secs(3), waiter)
        .await
        .expect("closed resolves although the saver follows the Session")
        .unwrap();
    wait_for_writes(&live, 1).await;
}

#[tokio::test]
async fn begin_new_session_saves_the_outgoing_session_first() {
    let (_dir, mut live, _view) = new_live();
    let old = live.session().id();
    live.update(|session| add_finished_user_turn(session, "last words"));
    live.begin_new_session(CallSettings::default());
    assert_eq!(live.store().read(old).unwrap().session.turns().len(), 1);
}

#[test]
fn a_panic_inside_update_never_saves_the_partial_change() {
    use crate::agent::todo::{TodoItem, TodoStatus};
    let todo = |content: &str| TodoItem {
        content: content.into(),
        status: TodoStatus::Todo,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut live, view) = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("hello"))
            .unwrap();
        session.replace_todos(vec![todo("published")]).unwrap();
    });
    let id = view.observe().id();

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        live.update(|session| {
            session.replace_todos(vec![todo("half applied")]).unwrap();
            panic!("closure fails after mutating");
        })
    }));
    assert!(panicked.is_err());
    drop(live);

    let stored = store.read(id).unwrap().session;
    assert_eq!(stored.todos().len(), 1);
    assert_eq!(stored.todos()[0].content, "published");
}

#[cfg(unix)]
#[test]
fn a_failed_resume_leaves_the_record_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let parent = record_for(finalized_session("launch"), Utc::now() - Duration::hours(1));
    let child = record_for(delegated(Session::new(), parent.id()), Utc::now());
    store.write(&parent).unwrap();
    store.write(&child).unwrap();
    // The store refuses to write through a symlink, so recovering the unsettled child fails.
    let child_path = store.child_session_path(parent.id(), child.id());
    let elsewhere = dir.path().join("child-copy.json");
    std::fs::rename(&child_path, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &child_path).unwrap();
    let parent_path = store.session_path(parent.id());
    let before = std::fs::read(&parent_path).unwrap();

    let started = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()));
    let failed = started.is_err();
    drop(started);

    assert!(failed, "recovery should fail on the symlinked child record");
    assert_eq!(std::fs::read(&parent_path).unwrap(), before);
}

#[tokio::test]
async fn a_root_that_loses_its_last_turn_leaves_no_resumable_record() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let rejected = live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap()
    });
    live.flush().await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 1);

    live.update(|session| session.reject_user_turn(rejected).unwrap());
    live.acknowledge_restorations(id, &[rejected]).unwrap();
    live.flush().await;
    assert!(live.store().read(id).is_err());
    assert!(live.store().latest().unwrap().is_none());

    // A later turn is saved again, as a new record for the same Session.
    live.update(|session| add_finished_user_turn(session, "again"));
    live.flush().await;
    assert_eq!(live.store().latest().unwrap().unwrap().id(), id);
}

#[tokio::test]
async fn acknowledging_a_restoration_never_writes_an_empty_root() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let rejected = live.update(|session| {
        let turn = session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap();
        session.reject_user_turn(turn).unwrap();
        turn
    });
    live.acknowledge_restorations(id, &[rejected]).unwrap();
    live.flush().await;
    assert!(live.store().latest().unwrap().is_none());
}

#[tokio::test]
async fn acknowledging_a_recovered_restoration_removes_the_turnless_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = session
        .create_pending_user_turn(UserMessage::new("recover @missing.txt"))
        .unwrap();
    session.start_user_turn_materialization(turn).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (mut live, view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = view.observe();
    assert!(resumed.turns().is_empty());
    assert!(
        store.read(record.id()).is_ok(),
        "recovery should leave a turnless record on disk"
    );

    live.acknowledge_restorations(record.id(), &[turn]).unwrap();
    live.flush().await;
    assert!(store.latest().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn a_failed_first_child_write_is_not_retried_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let path = store.child_session_path(parent, child.id());
    // A symlink at the record path makes the write fail.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "x").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    let result = LiveSession::start_child_with(store.clone(), child.clone(), |saved, first| {
        let written = saved.write(first);
        // The failure was transient; a retry on drop would now succeed.
        std::fs::remove_file(&path).unwrap();
        written
    });
    assert!(result.is_err());
    assert!(
        store.read_child(parent, child.id()).is_err(),
        "a spawn that failed must leave no child record"
    );
    assert!(!path.exists());
}

#[tokio::test]
async fn a_live_only_publish_keeps_a_recovered_record_until_its_restoration_is_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = session
        .create_pending_user_turn(UserMessage::new("recover @missing.txt"))
        .unwrap();
    session.start_user_turn_materialization(turn).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (mut live, view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let initial = view.observe();
    live.publish(&initial);
    live.flush().await;
    let kept = store.read(record.id()).unwrap();
    assert_eq!(kept.session.pending_restorations().len(), 1);

    live.acknowledge_restorations(record.id(), &[turn]).unwrap();
    live.flush().await;
    assert!(store.read(record.id()).is_err());
}

#[tokio::test]
async fn a_saver_wake_after_clear_does_not_rewrite_the_old_record() {
    let (_dir, mut live, view) = new_live();
    let id = live.session().id();
    live.update(|session| add_finished_user_turn(session, "kept"));
    live.flush().await;
    tokio::time::sleep(SETTLE).await;
    let before = live.store().read(id).unwrap();
    // A saver write lands in the gap between the lock release and the fresh publish.
    *live.saver.clear_gap.lock().unwrap() = Some(Box::new(|saver| saver.lock().write_latest()));
    live.begin_new_session(CallSettings::default());
    live.flush().await;
    let after = live.store().read(id).unwrap();
    assert_eq!(after.created_at, before.created_at);
    assert_eq!(after.updated_at, before.updated_at);
    assert_ne!(view.observe().id(), id);
    assert!(live.store().read(view.observe().id()).is_err());
}

#[tokio::test]
async fn a_late_queued_write_never_replaces_a_newer_published_session() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    live.update(|session| add_finished_user_turn(session, "one"));
    live.flush().await;
    tokio::time::sleep(SETTLE).await;
    let writes = live.write_count();
    let reached = Arc::new(tokio::sync::Notify::new());
    let proceed = Arc::new(tokio::sync::Notify::new());
    *live.saver.wake_gap.lock().unwrap() = Some((Arc::clone(&reached), Arc::clone(&proceed)));
    live.update(|session| add_finished_user_turn(session, "two"));
    // The saver woke for "two" and has not taken the lock; "three" is published first.
    tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
        .await
        .expect("the saver never woke for the second write");
    live.update(|session| add_finished_user_turn(session, "three"));
    // Park the saver's next wake so only the write for "two"'s wake lands before the read.
    *live.saver.wake_gap.lock().unwrap() = Some((
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    ));
    proceed.notify_one();
    wait_for_writes(&live, writes + 1).await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 3);
}

#[tokio::test]
async fn a_turnless_root_is_only_rewritten_while_restorations_are_pending() {
    // No record is created for a turnless root, even one holding restorations.
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    live.update(|session| {
        let turn = session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap();
        session.reject_user_turn(turn).unwrap();
    });
    live.flush().await;
    assert!(live.store().read(id).is_err());

    // An existing record is rewritten to hold the restorations, then removed on acknowledgment.
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let rejected = live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap()
    });
    live.flush().await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 1);
    live.update(|session| session.reject_user_turn(rejected).unwrap());
    live.flush().await;
    let rewritten = live.store().read(id).unwrap();
    assert!(rewritten.session.turns().is_empty());
    assert_eq!(rewritten.session.pending_restorations().len(), 1);

    live.acknowledge_restorations(id, &[rejected]).unwrap();
    live.flush().await;
    assert!(live.store().read(id).is_err());
}

#[tokio::test]
async fn live_only_changes_do_not_write() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    live.flush().await;
    let writes = live.write_count();
    live.update(|session| {
        session
            .live_mut()
            .set_tool_progress(Uuid::new_v4(), progress())
    });
    live.flush().await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), writes);
}

#[test]
fn begin_new_session_and_drop_each_write_the_latest_published_session() {
    let (_dir, mut live, view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| add_finished_user_turn(session, "last words"));
    let fresh = live.begin_new_session(CallSettings::default());
    assert_ne!(fresh.id(), id);
    assert_eq!(view.observe().id(), fresh.id());
    assert_eq!(store.read(id).unwrap().session.turns().len(), 1);

    live.update(|session| add_finished_user_turn(session, "unsaved"));
    drop(live);
    assert_eq!(store.read(fresh.id()).unwrap().session.turns().len(), 1);
}

#[tokio::test]
async fn the_saver_writes_the_settings_model_to_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, _) = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let model: crate::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let fresh = runtime.begin_new_session(CallSettings::with_model(model.clone()));
    runtime.update(|session| add_finished_user_turn(session, "hello"));
    runtime.flush().await;

    let record = store.read(fresh.id()).unwrap();
    let SessionKind::Root { model: stored, .. } = record.session.kind() else {
        panic!("a saved root Session is a root record");
    };
    assert_eq!(stored.as_ref(), Some(&model));
}

#[test]
fn startup_reports_the_model_id_a_session_was_saved_with() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let model: crate::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let mut saved = finalized_session("saved");
    saved.replace_settings(CallSettings::with_model(model.clone()));
    let with_model = record_for(saved, Utc::now());
    store.write(&with_model).unwrap();
    let without = record_for(finalized_session("old"), Utc::now());
    store.write(&without).unwrap();

    assert_eq!(
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(with_model.id()))
            .unwrap()
            .1
            .model,
        Some(model)
    );
    assert_eq!(
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(without.id()))
            .unwrap()
            .1
            .model,
        None
    );
    assert_eq!(
        LiveSession::validate_startup(&store, StartupSessionMode::New)
            .unwrap()
            .1
            .model,
        None
    );
}

fn config_with_model(model: &str) -> crate::config::Config {
    crate::config::Config {
        model: model.parse().unwrap(),
        ..crate::config::Config::default()
    }
}

#[test]
fn overlay_applies_the_stored_model_id_over_config() {
    let stored: crate::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();

    let overlaid = overlay_session_model(config_with_model("openai/gpt-5"), Some(&stored));

    assert_eq!(overlaid.model, stored);
}

#[test]
fn overlay_keeps_config_without_a_stored_model_id() {
    let config = config_with_model("openai/gpt-5");

    assert_eq!(overlay_session_model(config.clone(), None), config);
}

/// Rewrites a stored file as a v4 record: the old marker and no origin.
fn downgrade_to_v4(path: &Path) {
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    value.as_object_mut().unwrap().remove("origin");
    std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[test]
fn recovering_a_v4_root_with_an_unsettled_v4_child_rewrites_both_as_v5_with_the_origin() {
    let dir = tempfile::tempdir().unwrap();
    let origin = crate::project::SessionOrigin::new(
        "/tmp/handle-root".into(),
        "/tmp/handle-root/sub".into(),
    )
    .unwrap();
    let store = SessionStore::new(dir.path().into(), project(), origin.clone());
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, _) = awaiting_tool_response_session();
    let child = record_for(delegated(unfinished, root.id()), Utc::now());
    store.write(&root).unwrap();
    store.write(&child).unwrap();
    let root_path = store.session_path(root.id());
    let child_path = store.child_session_path(root.id(), child.id());
    downgrade_to_v4(&root_path);
    downgrade_to_v4(&child_path);

    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();

    for path in [&root_path, &child_path] {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(value["format"], "miso-session-v5", "{path:?}");
        assert_eq!(value["origin"], serde_json::to_value(&origin).unwrap());
    }
    assert!(
        store
            .read_child(root.id(), child.id())
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .is_settled()
    );
}

#[test]
fn recovering_a_resumed_record_keeps_the_stored_origin() {
    let dir = tempfile::tempdir().unwrap();
    let origin_at = |root: &str| {
        crate::project::SessionOrigin::new(root.into(), format!("{root}/sub").into()).unwrap()
    };
    let writer = SessionStore::new(dir.path().into(), project(), origin_at("/tmp/writer"));
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, _) = awaiting_tool_response_session();
    let child = record_for(delegated(unfinished, root.id()), Utc::now());
    writer.write(&root).unwrap();
    writer.write(&child).unwrap();
    let handle_origin = origin_at("/tmp/handle");
    let store = SessionStore::new(dir.path().into(), project(), handle_origin.clone());

    let (origin, target) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(root.id())).unwrap();
    let store = SessionStore::new(dir.path().into(), project(), origin);
    LiveSession::start(store.clone(), target.session).unwrap();

    for path in [
        store.session_path(root.id()),
        store.child_session_path(root.id(), child.id()),
    ] {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            value["origin"],
            serde_json::to_value(crate::session_store::test_origin()).unwrap(),
            "{path:?}"
        );
    }
}

fn record_at(
    origin: &crate::project::SessionOrigin,
    session: Session,
    updated_at: DateTime<Utc>,
) -> SessionRecord {
    SessionRecord::new(
        origin.clone(),
        None,
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

/// A temp git repo with a second worktree, as canonical paths.
fn repo_with_worktree() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    use crate::project::test_git::git;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "--allow-empty", "-q", "-m", "init"]);
    let other = base.join("other");
    git(&repo, &["worktree", "add", "-q", other.to_str().unwrap()]);
    (tmp, repo, other)
}

fn store_for(state: &Path, origin: &crate::project::SessionOrigin) -> SessionStore {
    let project = Project::from_origin(origin).unwrap();
    SessionStore::new(state.to_path_buf(), project, origin.clone())
}

#[test]
fn continue_in_a_worktree_returns_that_worktrees_latest_session_never_the_others() {
    let (tmp, repo, other) = repo_with_worktree();
    let state = tmp.path().join("state");
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(&state, &origin_a);
    let store_b = store_for(&state, &origin_b);
    let now = Utc::now();
    let in_b = record_at(&origin_b, finalized_session("b"), now - Duration::hours(1));
    let in_a = record_at(&origin_a, finalized_session("a"), now);
    store_a.write(&in_b).unwrap();
    store_a.write(&in_a).unwrap();

    let (got_origin_b, target_b) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Continue).unwrap();
    let (_, target_a) =
        LiveSession::validate_startup(&store_a, StartupSessionMode::Continue).unwrap();

    assert_eq!(target_b.session, StartupSession::Stored(in_b.id()));
    assert_eq!(got_origin_b, origin_b);
    assert_eq!(target_a.session, StartupSession::Stored(in_a.id()));
}

#[test]
fn continue_with_no_session_for_this_root_names_the_root() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(&tmp.path().join("state"), &origin_a);
    let store_b = store_for(&tmp.path().join("state"), &origin_b);
    store_a
        .write(&record_at(&origin_a, finalized_session("a"), Utc::now()))
        .unwrap();

    let err = LiveSession::validate_startup(&store_b, StartupSessionMode::Continue).unwrap_err();

    assert!(matches!(
        err,
        LiveSessionError::NoStoredSessionForWorkspaceRoot { .. }
    ));
    assert!(
        err.to_string()
            .contains(&origin_b.workspace_root().display().to_string()),
        "{err}"
    );
}

#[test]
fn resume_by_id_from_another_directory_returns_the_stored_origin() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(tmp.path(), &origin_a);
    let store_b = store_for(tmp.path(), &origin_b);
    let record = record_at(&origin_a, finalized_session("a"), Utc::now());
    store_a.write(&record).unwrap();

    let (origin, target) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Resume(record.id())).unwrap();

    assert_eq!(origin, origin_a);
    assert_eq!(target.session, StartupSession::Stored(record.id()));
}

#[test]
fn a_v4_records_target_uses_the_launch_origin() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let record = record_for(finalized_session("old"), Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    value.as_object_mut().unwrap().remove("origin");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    let (origin, _) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(record.id())).unwrap();

    assert_eq!(&origin, store.origin());
}

#[test]
fn start_opens_the_resolved_session_even_if_a_newer_one_appears() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let chosen = record_for(finalized_session("chosen"), Utc::now());
    store.write(&chosen).unwrap();
    let (_, target) = LiveSession::validate_startup(&store, StartupSessionMode::Continue).unwrap();
    store
        .write(&record_for(
            finalized_session("newer"),
            Utc::now() + Duration::seconds(30),
        ))
        .unwrap();

    let (_live, view) = LiveSession::start(store, target.session).unwrap();

    assert_eq!(view.observe().id(), chosen.id());
}

#[test]
fn new_after_resuming_from_elsewhere_writes_with_the_live_sessions_origin() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(tmp.path(), &origin_a);
    let store_b = store_for(tmp.path(), &origin_b);
    let record = record_at(&origin_a, finalized_session("a"), Utc::now());
    store_a.write(&record).unwrap();
    let (origin, target) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Resume(record.id())).unwrap();
    // The store handed to `start` carries the origin `validate_startup` resolved.
    let live_store = store_for(tmp.path(), &origin);
    let (mut live, _view) = LiveSession::start(live_store.clone(), target.session).unwrap();

    let fresh = live.begin_new_session(CallSettings::default());
    live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("after new"))
            .unwrap()
    });
    drop(live);

    assert_eq!(live_store.read(fresh.id()).unwrap().origin, origin_a);
}
