use super::*;

#[test]
fn write_replaces_records_without_leaving_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mut replacement = record.clone();
    replacement.branch = Some("feat/replaced-session".to_string());
    replacement.updated_at += Duration::seconds(10);

    store.write(&record).unwrap();
    store.write(&replacement).unwrap();

    assert_eq!(store.read(record.id()).unwrap(), replacement);
    let entries = std::fs::read_dir(store.session_path(record.id()).parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(entries, vec![format!("{}.json", record.id())]);
}

#[test]
fn write_removes_staged_file_when_persist_fails_before_commit() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let path = store.session_path(record.id());
    fs::create_dir_all(&path).unwrap();

    assert!(matches!(
        store.write(&record),
        Err(SessionStoreError::Io(_))
    ));

    let entries = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(entries, vec![format!("{}.json", record.id())]);
}

#[test]
fn write_io_errors_do_not_claim_the_store_was_being_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("not-a-directory");
    fs::write(&root, "file").unwrap();
    let store = SessionStore::for_test(root, project());

    let err = store.write(&session_record(Utc::now())).unwrap_err();

    assert!(err.to_string().starts_with("session store I/O error:"));
}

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
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let _ = session.select_ready_user_turns();
    session.start_assistant_turn().unwrap();
    session.append_response_text("partial");
    let record = SessionRecord::new(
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
fn write_accepts_streaming_assistant_turn_with_a_tool_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session
        .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"README.md\"}")
        .unwrap();
    let record = SessionRecord::new(
        crate::session_store::test_origin(),
        None,
        Utc::now(),
        Utc::now(),
        session,
    );

    store.write(&record).unwrap();
    assert_eq!(store.read(record.id()).unwrap(), record);
}

#[test]
fn latest_fails_on_invalid_records_and_filename_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let valid = session_record(Utc::now());
    store.write(&valid).unwrap();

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

    let err = store.latest().unwrap_err();

    assert!(matches!(
        err,
        SessionStoreError::Validation(_) | SessionStoreError::Parse(_)
    ));
}
