use super::*;
use crate::agent::types::apply_certain_decider;
use crate::agent::types::apply_decider;
use crate::agent::types::{apply_response_text, apply_start_assistant_turn};

#[test]
fn read_rejects_record_id_mismatch_with_requested_session_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mismatched_path = store.session_path(Uuid::new_v4());
    std::fs::create_dir_all(mismatched_path.parent().unwrap()).unwrap();
    std::fs::write(
        &mismatched_path,
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();

    let err = store
        .read(Uuid::parse_str(mismatched_path.file_stem().unwrap().to_str().unwrap()).unwrap())
        .unwrap_err();

    assert!(matches!(err, SessionStoreError::Validation(_)));
}

#[test]
fn read_rejects_streaming_assistant_turns_in_stored_records() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let _ = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "partial").unwrap();
    let record = StoredSession::new(
        crate::session_store::test_origin(),
        Some("feat/session-storage".to_string()),
        Utc::now() - Duration::seconds(5),
        Utc::now(),
        session,
    );
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();

    let err = store.read(record.id()).unwrap_err();

    assert!(matches!(err, SessionStoreError::Validation(_)));
}

#[test]
fn a_log_seeded_with_a_streaming_turn_holding_a_tool_checkpoint_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"README.md\"}")
    })
    .unwrap();
    let record = StoredSession::new(
        crate::session_store::test_origin(),
        None,
        Utc::now(),
        Utc::now(),
        session,
    );

    seed_record(&store, &record);
    let read = store.read(record.id()).unwrap();
    assert_eq!(
        read.session.durable_value().unwrap(),
        record.session.durable_value().unwrap()
    );
    // A log holds no live state, so the live half of the Session is the written one's.
    assert_eq!(
        StoredSession {
            session: record.session.clone(),
            ..read
        },
        record
    );
}

#[test]
fn latest_skips_invalid_records_and_filename_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let valid = session_record(Utc::now());
    seed_record(&store, &valid);

    let mismatched = session_record(Utc::now() + Duration::seconds(10));
    let mismatched_path = store.session_path(Uuid::new_v4());
    std::fs::create_dir_all(mismatched_path.parent().unwrap()).unwrap();
    std::fs::write(
        &mismatched_path,
        serde_json::to_string_pretty(&mismatched).unwrap(),
    )
    .unwrap();

    let invalid_path = store.session_path(Uuid::new_v4());
    std::fs::write(&invalid_path, "{not-json").unwrap();

    assert_eq!(store.latest().unwrap(), Some(valid.clone()));

    // With no Session left to continue, the user learns why.
    std::fs::remove_file(store.log_path(valid.id())).unwrap();
    assert!(matches!(
        store.latest().unwrap_err(),
        SessionStoreError::Validation(_) | SessionStoreError::Parse(_)
    ));
}

#[test]
fn latest_skips_a_record_that_is_not_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let valid = session_record(Utc::now());
    seed_record(&store, &valid);
    std::fs::write(store.session_path(Uuid::new_v4()), b"{\"a\":\"\xc3").unwrap();

    assert_eq!(store.latest().unwrap(), Some(valid.clone()));

    std::fs::remove_file(store.log_path(valid.id())).unwrap();
    assert!(matches!(
        store.latest().unwrap_err(),
        SessionStoreError::Validation(_)
    ));
}
