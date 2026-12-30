use super::*;
use miso_core::types::{PipedText, apply_certain_decider, apply_decider};

#[test]
fn start_new_does_not_create_session_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());

    let runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let session = runtime.session().clone();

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
    seed_record(&store, &older);
    seed_record(&store, &newer);

    let runtime = LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap();
    let session = runtime.session().clone();

    assert_eq!(session.id(), newer.id());
}

#[test]
fn continue_rewrites_stored_submitting_user_turn_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let session = submitting_session("submitting");
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let runtime = LiveSession::start_mode(store, StartupSessionMode::Continue).unwrap();
    let session = runtime.session().clone();

    assert!(!session.has_submitting_user_turn());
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
    seed_record(&store, &record);

    let runtime = LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = runtime.session().clone();

    assert!(!resumed.has_submitting_user_turn());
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
    seed_record(&store, &record);

    let runtime = LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = runtime.session().clone();

    assert!(!resumed.has_submitting_user_turn());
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

#[tokio::test]
async fn resume_checkpoints_materializing_removal_and_exposes_restoration() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("retry @\"missing file.txt\" explicitly"))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn_id, UserMessage::new("keep this too"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn_id)).unwrap();
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let runtime =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = runtime.session().clone();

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
    runtime.flush().await.unwrap();
    assert!(store.read(record.id()).unwrap().session.turns().is_empty());
}

#[test]
fn recovery_text_survives_restart_before_ui_receives_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("recover @missing.txt"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(id)).unwrap();
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);
    let _ =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = live.session().clone();
    assert!(
        !resumed.pending_restorations().is_empty(),
        "cleanup must retain a durable restoration copy"
    );
}

#[tokio::test]
async fn restoration_acknowledgment_is_durable_idempotent_and_session_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("restore me"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.reject_user_turn(turn_id)).unwrap();
    seed(&store, &session);
    let original = session.id();
    store.read(original).unwrap();
    let other = runtime.session().clone();
    // The UI acknowledges a batch of a Session it has left. It was a turnless
    // root, so nothing is left to resume once the restorations are acknowledged.
    runtime
        .acknowledge_restorations(original, &[turn_id])
        .await
        .unwrap();
    runtime
        .acknowledge_restorations(original, &[turn_id])
        .await
        .unwrap();
    assert!(
        matches!(
            store.read(original),
            Err(SessionStoreError::NotFound { .. })
        ),
        "an acknowledged turnless root must not stay resumable"
    );
    assert_ne!(other.id(), original);
    // The live Session's acknowledgment is a commit, logged with its turns.
    let id = other.id();
    let other_id = runtime.change(|draft| {
        add_finished_user_turn(draft, "kept");
        let rejected = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("other text")))
            .unwrap();
        draft
            .apply_decider(|s| s.reject_user_turn(rejected))
            .unwrap();
        rejected
    });
    runtime
        .acknowledge_restorations(id, &[other_id])
        .await
        .unwrap();
    assert!(runtime.session().pending_restorations().is_empty());
    drop(runtime);
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    let resumed = live.session().clone();
    assert!(resumed.pending_restorations().is_empty());
    assert_eq!(resumed.turns().len(), 1);
}

#[tokio::test]
async fn failed_restoration_acknowledgment_for_an_earlier_session_keeps_the_log_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("restore me"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.reject_user_turn(turn_id)).unwrap();
    seed(&store, &session);
    let id = session.id();
    let original_path = store.log_path(id);
    // Preserve the log at a backup path and make the open fail.
    let backup = original_path.with_extension("backup");
    std::fs::rename(&original_path, &backup).unwrap();
    std::fs::create_dir(&original_path).unwrap();
    assert!(
        runtime
            .acknowledge_restorations(id, &[turn_id])
            .await
            .is_err()
    );
    std::fs::remove_dir(&original_path).unwrap();
    std::fs::rename(&backup, &original_path).unwrap();
    let durable = store.read(id).unwrap();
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
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(first)).unwrap();
    let second = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(second)).unwrap();
    assert_eq!(
        apply_certain_decider(&mut session, |s| s.select_ready_user_turns()),
        vec![first, second]
    );
    let snapshotted = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("snapshotted"))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.start_user_turn_materialization(snapshotted)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(
            snapshotted,
            vec![
                ToolItem::fixture(
                    "read",
                    r#"{"path":"notes.txt","offset":1,"limit":2000}"#,
                    ToolItemStatus::Completed,
                    Some(miso_core::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "1:durable".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::user_context("user_read_1")),
            ],
        )
    })
    .unwrap();
    let ready_before = serde_json::to_vec(&session.turns()[2]).unwrap();
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let runtime = LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = runtime.session().clone();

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
async fn the_first_commit_creates_the_log_and_later_commits_keep_created_at() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    runtime.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("hello")))
            .unwrap()
    });
    runtime.flush().await.unwrap();
    let id = runtime.session().id();
    let first = store.read(id).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    runtime.change(|draft| draft.set_model("openai/other/model".parse().unwrap()));
    runtime.flush().await.unwrap();
    let second = store.read(id).unwrap();

    assert_eq!(first.created_at, second.created_at);
    assert!(second.updated_at > first.updated_at);
}

#[tokio::test]
async fn a_saved_resumed_session_keeps_the_stored_origin() {
    let dir = tempfile::tempdir().unwrap();
    let writer = SessionStore::for_test(dir.path().to_path_buf(), project());
    let session = finalized_session("hello");
    seed(&writer, &session);
    let handle_origin = miso_core::project::SessionOrigin::new(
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
    let mut runtime = LiveSession::start(store.clone(), target.session).unwrap();

    runtime.change(|draft| draft.set_model("openai/other/model".parse().unwrap()));
    runtime.flush().await.unwrap();

    assert_eq!(
        store.read(session.id()).unwrap().origin,
        crate::session_store::test_origin()
    );
}

const DIFF: &str = "@@ -1 +1 @@\n-/clear\n+ kept\n";

fn piped_message(content: &str, piped: &str) -> UserMessage {
    UserMessage {
        content: content.into(),
        skill_request: None,
        piped: Some(PipedText::parse(piped).unwrap()),
        plan: None,
    }
}

fn piped_texts(turn: &Turn) -> Option<Vec<&str>> {
    turn.as_user().map(|user| {
        user.items()
            .iter()
            .map(|item| item.piped().map(PipedText::as_str).unwrap_or_default())
            .collect()
    })
}

#[tokio::test]
async fn piped_text_survives_a_session_log_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let turn_id = runtime.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(piped_message("review this", DIFF)))
            .unwrap()
    });
    runtime.flush().await.unwrap();
    let id = runtime.session().id();
    drop(runtime);

    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    let resumed = live.session().clone();

    assert_eq!(
        piped_texts(&resumed.turns()[0]),
        Some(vec![DIFF]),
        "the piped text came back from the log"
    );
    assert_eq!(
        resumed.user_turn(turn_id).unwrap().text(),
        "review this",
        "and is never part of the turn's text"
    );
}

#[test]
fn a_log_written_without_a_piped_field_loads_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    seed(&store, &session);
    let path = store.log_path(session.id());

    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        !written.contains("piped"),
        "an item without piped text is written as before"
    );
    let replayed = crate::session_store::log::replay_log(&path)
        .unwrap()
        .expect("the log holds a Session");
    assert_eq!(replayed.turns(), session.turns());
    assert_eq!(piped_texts(&replayed.turns()[0]), Some(vec![""]));
}

#[test]
fn piped_text_survives_joining_a_queued_turn_and_recovery_from_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(piped_message("review this", DIFF))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn, piped_message("and the tests", "SECOND\n"))
    })
    .unwrap();
    seed(&store, &session);

    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let resumed = live.session().clone();
    let user = resumed.user_turn(turn).unwrap();

    assert_eq!(user.text(), "review this\n\nand the tests");
    assert_eq!(
        piped_texts(&resumed.turns()[0]),
        Some(vec![DIFF, "SECOND\n"])
    );
}
