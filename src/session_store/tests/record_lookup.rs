use super::*;

#[test]
fn session_store_resolves_paths_under_config_home() {
    let store =
        SessionStore::from_config_root(PathBuf::from("/tmp/xdg/miso"), project(), test_origin());
    let path = store.session_path(Uuid::nil());

    assert_eq!(
        path,
        PathBuf::from(format!(
            "/tmp/xdg/miso/sessions/{}/{}.json",
            project().key().as_str(),
            Uuid::nil()
        ))
    );
}

#[test]
fn session_record_json_round_trips_with_metadata_and_session_content() {
    let record = session_record(Utc::now());

    let json = serde_json::to_string(&record).unwrap();
    let round_trip: SessionRecord = serde_json::from_str(&json).unwrap();

    assert_eq!(round_trip, record);
}

#[test]
fn record_carries_the_format_marker_and_no_redundant_id() {
    let record = session_record(Utc::now());
    let value = serde_json::to_value(&record).unwrap();

    assert_eq!(value["format"], "miso-session-v5");
    assert!(value.get("id").is_none());
    assert_eq!(value["session"]["id"], record.id().to_string());
}

#[test]
fn session_record_deserializes_legacy_user_turns_without_tool_items() {
    let now = Utc::now();
    let session_id = Uuid::new_v4();
    let record: SessionRecord = serde_json::from_value(serde_json::json!({
        "format": "miso-session-v5",
        "origin": test_origin(),
        "branch": null,
        "created_at": now,
        "updated_at": now,
        "session": {
            "kind": { "Root": {} },
            "id": session_id,
            "turns": [{
                "User": {
                    "id": Uuid::new_v4(),
                    "started_at": now,
                    "ended_at": now,
                    "items": [{ "text": "hello" }],
                    "status": "Done"
                }
            }]
        }
    }))
    .unwrap();

    let Turn::User(user) = &*record.session.turns()[0] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items().is_empty());
}

#[test]
fn explicit_and_latest_loading_reject_a_stale_tool_key_without_rewriting_records() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let mut record = session_record(Utc::now());
    record.session.start_assistant_turn().unwrap();
    record
        .session
        .append_provider_tool_call("p", "c", "retired_tool", "{}")
        .unwrap();
    store.write(&record).unwrap();
    let path = store.session_path(record.id());
    let mut value = serde_json::to_value(&record).unwrap();
    let turns = value["session"]["turns"].as_array_mut().unwrap();
    let tool = &mut turns.last_mut().unwrap()["Assistant"]["items"][0]["Tool"];
    // The key the removed per-item format marker used to occupy.
    tool["format"] = serde_json::json!("miso-tool-v1");
    let stale = serde_json::to_vec(&value).unwrap();
    fs::write(&path, &stale).unwrap();
    assert!(
        store
            .read(record.id())
            .unwrap_err()
            .to_string()
            .contains("unknown field `format`")
    );
    assert!(store.latest().unwrap_err().to_string().contains("format"));
    assert_eq!(fs::read(path).unwrap(), stale);
}

#[test]
fn latest_session_lookup_uses_updated_at_rather_than_filesystem_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let older = session_record(Utc::now());
    let newer = session_record(Utc::now() + Duration::seconds(10));

    store.write(&newer).unwrap();
    store.write(&older).unwrap();

    let latest = store.latest().unwrap().unwrap();
    assert_eq!(latest.id(), newer.id());
}

#[test]
fn resume_lookup_requires_exact_full_uuid_within_one_project() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    store.write(&record).unwrap();

    let loaded = store.read(record.id()).unwrap();
    assert_eq!(loaded.id(), record.id());
    assert!(store.read(Uuid::new_v4()).is_err());
}

#[test]
fn read_reports_missing_session_files_as_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    store.write(&record).unwrap();

    assert!(matches!(
        store.read(Uuid::new_v4()),
        Err(SessionStoreError::NotFound { .. })
    ));
}

#[test]
fn read_reports_missing_project_directory_as_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("missing").join("root"), project());

    assert!(matches!(
        store.read(Uuid::new_v4()),
        Err(SessionStoreError::NotFound { .. })
    ));
}

#[test]
fn session_store_creates_parent_directories_as_needed() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("missing").join("root"), project());
    let record = session_record(Utc::now());

    store.write(&record).unwrap();

    assert!(store.session_path(record.id()).exists());
}
