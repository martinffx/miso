use super::*;

/// Writes the pre-marker fixture under a fresh id, as an old miso would have
/// left it in the project directory, and returns that id.
fn write_old_format_root(store: &SessionStore) -> Uuid {
    let id = Uuid::new_v4();
    let mut value: serde_json::Value = serde_json::from_str(OLD_FORMAT_SESSION).unwrap();
    value["id"] = serde_json::json!(id);
    value["session"]["id"] = serde_json::json!(id);
    let path = store.session_path(id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    id
}

#[test]
fn read_rejects_the_previous_v3_format_without_migrating_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["format"] = serde_json::json!("miso-session-v3");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    let err = store.read(record.id()).unwrap_err();

    assert!(
        matches!(&err, SessionStoreError::UnsupportedFormat { found: Some(found) } if found == "miso-session-v3"),
        "{err:?}"
    );
}

#[test]
fn read_reports_an_old_format_session_as_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let id = write_old_format_root(&store);

    let err = store.read(id).unwrap_err();

    assert!(
        matches!(&err, SessionStoreError::UnsupportedFormat { found: None }),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "session record has no format marker; it was written by an older miso and is not migrated"
    );
}

#[test]
fn read_reports_a_foreign_format_marker_as_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["format"] = serde_json::json!("miso-session-v1");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    let err = store.read(record.id()).unwrap_err();

    assert!(
        matches!(&err, SessionStoreError::UnsupportedFormat { found: Some(found) } if found == "miso-session-v1"),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "session record has unsupported format \"miso-session-v1\"; it was written by an older miso and is not migrated"
    );
}

#[test]
fn latest_skips_old_format_roots_and_returns_the_current_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    write_old_format_root(&store);
    let current = session_record(Utc::now() - Duration::hours(1));
    seed_record(&store, &current);

    assert_eq!(store.latest().unwrap(), Some(current.clone()));
}

#[test]
fn latest_with_only_old_format_roots_reports_how_many_are_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    write_old_format_root(&store);
    write_old_format_root(&store);

    let err = store.latest().unwrap_err();

    assert_eq!(
        err.to_string(),
        "2 session(s) from an older miso are not supported"
    );
}

#[test]
fn latest_reports_only_unsupported_when_the_readable_roots_belong_to_another_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    write_old_format_root(&store);
    seed_record(
        &store,
        &record_with_origin(origin_at("/work/other"), Utc::now()),
    );

    let err = store.latest().unwrap_err();

    assert!(
        matches!(err, SessionStoreError::OnlyUnsupportedSessions { count: 1 }),
        "{err:?}"
    );
}

#[test]
fn latest_reports_a_corrupt_file_over_an_old_format_root_only_when_nothing_reads() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    write_old_format_root(&store);
    let current = session_record(Utc::now());
    seed_record(&store, &current);
    std::fs::write(store.session_path(Uuid::new_v4()), "{not-json").unwrap();

    assert_eq!(store.latest().unwrap(), Some(current.clone()));

    std::fs::remove_file(store.log_path(current.id())).unwrap();
    let err = store.latest().unwrap_err();

    assert!(matches!(err, SessionStoreError::Parse(_)), "{err:?}");
}

#[test]
fn children_skip_old_format_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let parent = Uuid::new_v4();
    let now = Utc::now();
    let child = StoredSession::new(
        crate::session_store::test_origin(),
        None,
        now,
        now,
        delegated_session(parent),
    );
    seed_record(&store, &child);
    let old_id = Uuid::new_v4();
    let mut value: serde_json::Value = serde_json::from_str(OLD_FORMAT_SESSION).unwrap();
    value["session"]["id"] = serde_json::json!(old_id);
    std::fs::write(
        store.child_session_path(parent, old_id),
        serde_json::to_string(&value).unwrap(),
    )
    .unwrap();

    assert_eq!(store.children(parent).unwrap(), vec![child]);
}
