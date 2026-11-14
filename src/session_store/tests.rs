use super::*;
use crate::agent::types::{Turn, UserMessage, UserTurn, UserTurnStatus};
use chrono::Duration;
use std::path::Path;

fn session_record(updated_at: DateTime<Utc>) -> SessionRecord {
    let created_at = updated_at - Duration::seconds(5);
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text("world");
    session.finalize_assistant_turn().unwrap();

    SessionRecord::new(
        crate::session_store::test_origin(),
        Some("feat/session-storage".to_string()),
        created_at,
        updated_at,
        session,
    )
}

fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

#[cfg(unix)]
#[test]
fn non_utf8_origin_paths_round_trip_exactly() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("store"), project());
    let mut record = session_record(Utc::now());
    record.origin = SessionOrigin::new(
        PathBuf::from(OsStr::from_bytes(b"/tmp/r\xffepo")),
        PathBuf::from(OsStr::from_bytes(b"/tmp/r\xffepo/s\x80rc")),
    )
    .unwrap();

    store.write(&record).unwrap();
    let replay = store.read(record.id()).unwrap();

    assert_eq!(replay.origin, record.origin);
    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(
        value["origin"]["workspace_root"],
        "unix-bytes:2f746d702f72ff65706f"
    );
}

#[test]
fn utf8_origin_paths_serialise_as_plain_strings() {
    let value = serde_json::to_value(session_record(Utc::now())).unwrap();
    let origin = crate::session_store::test_origin();
    assert_eq!(
        value["origin"]["workspace_root"],
        origin.workspace_root().to_str().unwrap()
    );
}

#[test]
fn skill_results_round_trip_without_an_installed_package() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("store"), project());
    let mut value = serde_json::to_value(session_record(Utc::now())).unwrap();
    value["session"]["turns"][0]["User"]["items"][0] = serde_json::json!({
        "text":"/review @src", "skill_request":{"name":"review", "arguments":"@src"}
    });
    value["session"]["turns"][0]["User"]["tool_items"] = serde_json::json!([{
        "id":Uuid::new_v4(), "name":"skill",
        "origin":{"kind":"user_context", "call_id":"skill_1"},
        "input":"{\"name\":\"review\"}",
        "lifecycle":{"Exec":{"Settled":{
            "result":{"status":"completed", "output":{
                "text":"Stored instructions", "data":{"name":"review", "base_directory":"/deleted/skills/review", "arguments":"@src"}
            }},
            "clearance":{"Ungated":"Unprepared"}
        }}}
    }]);
    let record: SessionRecord = serde_json::from_value(value).unwrap();
    store.write(&record).unwrap();
    let replay = store.read(record.id()).unwrap();
    assert_eq!(replay.session.turns(), record.session.turns());
    replay.session.assert_round_trips_for_test();
}

#[test]
fn todo_storage_preserves_content_order_and_accepts_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    for todos in [
        serde_json::json!([]),
        serde_json::json!([
            {"content": "  Keep full text\n界  ", "status": "done"},
            {"content": "Active", "status": "in_progress"},
            {"content": "Pending", "status": "todo"}
        ]),
        serde_json::json!(
            (0..20)
                .map(|_| serde_json::json!({
                    "content": "界".repeat(1000), "status": "done"
                }))
                .collect::<Vec<_>>()
        ),
    ] {
        let mut value = serde_json::to_value(session_record(Utc::now())).unwrap();
        value["session"]["todos"] = todos.clone();
        let record: SessionRecord = serde_json::from_value(value).unwrap();
        store.write(&record).unwrap();
        let restored = store.read(record.id()).unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap()["session"]["todos"],
            todos
        );
    }
}

#[test]
fn todo_storage_rejects_malformed_present_lists() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    store.write(&record).unwrap();
    for todos in [
        serde_json::json!(null),
        serde_json::json!({}),
        serde_json::json!([{"content": "x"}]),
        serde_json::json!([{"status": "todo"}]),
        serde_json::json!([{"content": "x", "status": "pending"}]),
        serde_json::json!([{"content": "x", "status": "todo", "id": "extra"}]),
        serde_json::json!([{"content": " \n\t\u{2003}", "status": "todo"}]),
        serde_json::json!([{"content": "界".repeat(1001), "status": "todo"}]),
        serde_json::json!(
            (0..21)
                .map(|_| serde_json::json!({"content": "x", "status": "done"}))
                .collect::<Vec<_>>()
        ),
        serde_json::json!(
            (0..2)
                .map(|_| serde_json::json!({"content": "x", "status": "in_progress"}))
                .collect::<Vec<_>>()
        ),
    ] {
        let mut value = serde_json::to_value(&record).unwrap();
        value["session"]["todos"] = todos.clone();
        fs::write(
            store.session_path(record.id()),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        assert!(store.read(record.id()).is_err(), "accepted {todos}");
    }
}

#[test]
fn malformed_tool_facts_are_rejected_before_recovery_rewrites_records() {
    use crate::agent::live_session::{LiveSession, StartupSessionMode};
    use crate::tool::{ApprovalRequest, GateRequest};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("p", "c", "runtime", "{}")
        .unwrap();
    let mut request = GateRequest::new(json!({}));
    request.approval = Some(ApprovalRequest {
        shell: None,
        title: "approve".into(),
        details: json!({}),
    });
    session.prepare_provider_tool(id, request).unwrap();
    let mut record = session_record(Utc::now());
    record.session = session;
    store.write(&record).unwrap();
    let path = store.session_path(record.id());
    let baseline = serde_json::to_value(&record).unwrap();
    for (status, field, value) in [
        ("AwaitingApproval", "approval", json!(null)),
        ("Approved", "canonical_arguments", json!(null)),
        ("Running", "canonical_arguments", json!(null)),
        (
            "Failed",
            "output",
            json!({"status":"failed","output":{"text":"success","data":null,"ui":null,"source_sha256":null},"code":"failed","message":"failure"}),
        ),
        (
            "Completed",
            "output",
            json!({"status":"completed","output":{"text":"done","data":null,"ui":null,"source_sha256":null},"code":"unexpected","message":null}),
        ),
        (
            "Denied",
            "output",
            json!({"status":"denied","output":null,"code":null,"message":null}),
        ),
        (
            "Cancelled",
            "output",
            json!({"status":"cancelled","output":null,"code":"unexpected","message":null}),
        ),
        (
            "Interrupted",
            "output",
            json!({"status":"interrupted","output":null,"code":null,"message":"unexpected"}),
        ),
    ] {
        let mut malformed = baseline.clone();
        let tool = &mut malformed["session"]["turns"][0]["Assistant"]["items"][0]["Tool"];
        assert!(tool.is_object());
        tool["status"] = json!(status);
        tool[field] = value;
        let bytes = serde_json::to_vec(&malformed).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(store.read(record.id()).is_err(), "{status}, {field}");
        assert!(store.latest().is_err());
        assert!(
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id()))
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn todo_storage_defaults_missing_field_to_empty() {
    let mut value = serde_json::to_value(session_record(Utc::now())).unwrap();
    value["session"].as_object_mut().unwrap().remove("todos");
    let record: SessionRecord = serde_json::from_value(value).unwrap();
    assert_eq!(
        serde_json::to_value(record).unwrap()["session"]["todos"],
        serde_json::json!([])
    );
}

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

#[cfg(unix)]
#[test]
fn session_store_repairs_private_unix_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());

    store.write(&record).unwrap();

    let path = store.session_path(record.id());
    let project_dir = path.parent().unwrap();
    assert_eq!(
        fs::metadata(project_dir).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );

    fs::set_permissions(project_dir, fs::Permissions::from_mode(0o4700)).unwrap();
    fs::set_permissions(
        store.session_path(record.id()),
        fs::Permissions::from_mode(0o4600),
    )
    .unwrap();

    store.read(record.id()).unwrap();

    assert_eq!(
        fs::metadata(project_dir).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        fs::metadata(store.session_path(record.id()))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
}

#[cfg(unix)]
#[test]
fn repair_private_file_leaves_compliant_mode_metadata_unchanged() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::time::Duration;

    let file = tempfile::NamedTempFile::new().unwrap();
    fs::set_permissions(file.path(), fs::Permissions::from_mode(0o600)).unwrap();
    let before = fs::metadata(file.path()).unwrap();

    std::thread::sleep(Duration::from_millis(10));
    repair_private_file(file.path()).unwrap();

    let after = fs::metadata(file.path()).unwrap();
    assert_eq!(
        (before.ctime(), before.ctime_nsec()),
        (after.ctime(), after.ctime_nsec())
    );
}

#[cfg(not(unix))]
#[test]
fn latest_returns_none_when_project_directory_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());

    assert_eq!(store.latest().unwrap(), None);
}

#[cfg(unix)]
#[test]
fn read_rejects_symlinked_session_files_without_repairing_the_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());
    let target = dir.path().join("target.json");
    fs::write(&target, serde_json::to_string_pretty(&record).unwrap()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let path = store.session_path(record.id());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    symlink(&target, &path).unwrap();

    assert!(matches!(
        store.read(record.id()),
        Err(SessionStoreError::Io(_))
    ));
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[cfg(unix)]
#[test]
fn latest_rejects_symlinked_project_directories_without_repairing_the_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());
    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    fs::write(
        target.join(format!("{}.json", record.id())),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    let project_dir = store
        .session_path(record.id())
        .parent()
        .unwrap()
        .to_path_buf();
    fs::create_dir_all(project_dir.parent().unwrap()).unwrap();
    symlink(&target, project_dir).unwrap();

    assert!(matches!(store.latest(), Err(SessionStoreError::Io(_))));
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[cfg(unix)]
#[test]
fn latest_rejects_symlinked_session_files_without_repairing_the_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());
    let target = dir.path().join("target.json");
    fs::write(&target, serde_json::to_string_pretty(&record).unwrap()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let path = store.session_path(record.id());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&target, path).unwrap();

    assert!(matches!(store.latest(), Err(SessionStoreError::Io(_))));
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[cfg(unix)]
#[test]
fn write_rejects_existing_symlinked_session_files() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());
    let target = dir.path().join("target.json");
    fs::write(&target, "original").unwrap();
    let path = store.session_path(record.id());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    symlink(&target, &path).unwrap();

    assert!(matches!(
        store.write(&record),
        Err(SessionStoreError::Io(_))
    ));
    assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_to_string(target).unwrap(), "original");
}

#[cfg(unix)]
#[test]
fn latest_returns_none_when_project_directory_is_missing_on_unix() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());

    assert_eq!(store.latest().unwrap(), None);
}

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

fn delegated_session(parent: Uuid) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    Session::delegated(
        Default::default(),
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
fn children_skips_unreadable_siblings_and_keeps_valid_records() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let parent = Uuid::new_v4();
    let now = Utc::now();
    let session = delegated_session(parent);
    let child = SessionRecord::new(crate::session_store::test_origin(), None, now, now, session);
    store.write(&child).unwrap();

    // A corrupt file inside this parent's own children/ directory (a true
    // sibling under the new nested layout) must be skipped, not fail the scan.
    let corrupt_child_path = store.child_session_path(parent, Uuid::new_v4());
    std::fs::write(&corrupt_child_path, "{not-json").unwrap();

    let children = store.children(parent).unwrap();

    assert_eq!(children, vec![child.clone()]);

    // A corrupt file at the flat, root-level layout is a completely separate
    // namespace now and must not affect children() at all.
    let corrupt_root_path = store.session_path(Uuid::new_v4());
    std::fs::write(&corrupt_root_path, "{not-json").unwrap();
    assert_eq!(store.children(parent).unwrap(), vec![child]);

    // roots()/latest() must stay strict: a corrupt root-level file still fails
    // them, but a corrupt file nested under some other root's children/
    // directory must never reach this flat scan at all.
    assert!(store.latest().is_err());
}

#[test]
fn children_are_isolated_per_root_and_unaffected_by_other_roots_children() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let root_a = Uuid::new_v4();
    let root_b = Uuid::new_v4();
    let now = Utc::now();

    let session_a = delegated_session(root_a);
    let child_a = SessionRecord::new(
        crate::session_store::test_origin(),
        None,
        now,
        now,
        session_a,
    );
    store.write(&child_a).unwrap();

    let session_b = delegated_session(root_b);
    let child_b = SessionRecord::new(
        crate::session_store::test_origin(),
        None,
        now,
        now,
        session_b,
    );
    store.write(&child_b).unwrap();

    // Each root only ever sees its own children.
    assert_eq!(store.children(root_a).unwrap(), vec![child_a.clone()]);
    assert_eq!(store.children(root_b).unwrap(), vec![child_b.clone()]);

    // A corrupt file under root_b's own children/ directory must not affect
    // root_a's scan at all: children() only ever reads root_a's subdirectory.
    let corrupt_under_b = store.child_session_path(root_b, Uuid::new_v4());
    std::fs::write(&corrupt_under_b, "{not-json").unwrap();
    assert_eq!(store.children(root_a).unwrap(), vec![child_a]);
    // root_b's own scan still tolerates its own corrupt sibling.
    assert_eq!(store.children(root_b).unwrap(), vec![child_b]);
}

fn record_with_two_pending_user_turns() -> SessionRecord {
    let now = Utc::now();
    let pending = || {
        Turn::User(UserTurn::for_test(
            Uuid::new_v4(),
            now,
            &[],
            UserTurnStatus::Pending,
        ))
    };
    SessionRecord::new(
        crate::session_store::test_origin(),
        None,
        now,
        now,
        Session::with_turns_for_test(vec![pending(), pending()]),
    )
}

#[test]
fn read_reports_a_rule_violating_stored_session_as_validation_with_the_rule_message() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = record_with_two_pending_user_turns();
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();

    let err = store.read(record.id()).unwrap_err();

    assert!(matches!(&err, SessionStoreError::Validation(_)), "{err:?}");
    assert_eq!(
        err.to_string(),
        "invalid session record: session contains multiple pending user turns"
    );
}

#[test]
fn session_deserialization_rejects_rule_violations_at_the_parse_boundary() {
    let json = serde_json::to_string(&record_with_two_pending_user_turns().session).unwrap();

    let err = Session::from_json_for_test(&json).unwrap_err();

    assert!(
        err.to_string()
            .contains("session contains multiple pending user turns"),
        "{err}"
    );
}

const OLD_FORMAT_SESSION: &str = include_str!("fixtures/old_format_session.json");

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
    store.write(&current).unwrap();

    assert_eq!(store.latest().unwrap(), Some(current.clone()));
    assert_eq!(store.roots().unwrap(), vec![current]);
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
    store
        .write(&record_with_origin(origin_at("/work/other"), Utc::now()))
        .unwrap();

    let err = store.latest().unwrap_err();

    assert!(
        matches!(err, SessionStoreError::OnlyUnsupportedSessions { count: 1 }),
        "{err:?}"
    );
}

#[test]
fn latest_still_fails_strictly_on_a_corrupt_file_next_to_an_old_format_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    write_old_format_root(&store);
    store.write(&session_record(Utc::now())).unwrap();
    std::fs::write(store.session_path(Uuid::new_v4()), "{not-json").unwrap();

    let err = store.latest().unwrap_err();

    assert!(matches!(err, SessionStoreError::Parse(_)), "{err:?}");
}

#[test]
fn children_skip_old_format_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let parent = Uuid::new_v4();
    let now = Utc::now();
    let child = SessionRecord::new(
        crate::session_store::test_origin(),
        None,
        now,
        now,
        delegated_session(parent),
    );
    store.write(&child).unwrap();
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

#[test]
fn only_a_records_first_write_is_synced() {
    assert!(needs_sync(false));
    assert!(!needs_sync(true));
}

#[cfg(unix)]
#[test]
fn write_syncs_the_file_and_directory_only_on_a_records_first_write() {
    use std::sync::atomic::Ordering::SeqCst;
    let root = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(root.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let syncs = || store.syncs.load(SeqCst);

    store.write(&record).unwrap();
    assert_eq!(syncs(), 2);
    store.write(&record).unwrap();
    assert_eq!(syncs(), 2);
    store.remove(record.id()).unwrap();
    store.write(&record).unwrap();
    assert_eq!(syncs(), 4);
}

#[test]
fn a_record_survives_its_first_write_and_a_rewrite() {
    let root = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(root.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    store.write(&record).unwrap();
    store.write(&record).unwrap();
    assert_eq!(store.read(record.id()).unwrap(), record);
}

fn origin_at(root: &str) -> crate::project::SessionOrigin {
    crate::project::SessionOrigin::new(root.into(), format!("{root}/sub").into()).unwrap()
}

fn record_with_origin(
    origin: crate::project::SessionOrigin,
    updated_at: DateTime<Utc>,
) -> SessionRecord {
    SessionRecord {
        origin,
        ..session_record(updated_at)
    }
}

#[test]
fn a_v5_record_round_trips_with_its_origin() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = record_with_origin(origin_at("/work/other"), Utc::now());

    store.write(&record).unwrap();

    let read = store.read(record.id()).unwrap();
    assert_eq!(read, record);
    assert_eq!(read.origin, origin_at("/work/other"));
}

#[test]
fn a_v4_record_reads_with_the_handles_origin() {
    let dir = tempfile::tempdir().unwrap();
    let handle_origin = origin_at("/work/handle");
    let store = SessionStore::new(dir.path().to_path_buf(), project(), handle_origin.clone());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    value.as_object_mut().unwrap().remove("origin");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    let read = store.read(record.id()).unwrap();

    assert_eq!(read.origin, handle_origin);
    assert_eq!(read.session, record.session);
    assert_eq!(store.latest().unwrap().unwrap().origin, handle_origin);
}

#[test]
fn the_v4_fixture_reads_with_the_handles_origin() {
    let dir = tempfile::tempdir().unwrap();
    let handle_origin = origin_at("/work/handle");
    let store = SessionStore::new(dir.path().to_path_buf(), project(), handle_origin.clone());
    let fixture = include_str!("fixtures/v4_root_session.json");
    let value: serde_json::Value = serde_json::from_str(fixture).unwrap();
    assert_eq!(value["format"], "miso-session-v4");
    assert!(value.get("origin").is_none());
    let id: Uuid = value["session"]["id"].as_str().unwrap().parse().unwrap();
    let path = store.session_path(id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, fixture).unwrap();

    assert_eq!(store.read(id).unwrap().origin, handle_origin);
}

#[test]
fn a_v5_record_without_an_origin_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value.as_object_mut().unwrap().remove("origin");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    assert!(matches!(
        store.read(record.id()),
        Err(SessionStoreError::Parse(_))
    ));
}

#[test]
fn an_unknown_format_is_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["format"] = serde_json::json!("miso-session-v6");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    assert!(matches!(
        store.read(record.id()),
        Err(SessionStoreError::UnsupportedFormat { found: Some(found) }) if found == "miso-session-v6"
    ));
}

#[test]
fn two_projects_on_one_store_root_write_to_separate_directories() {
    let dir = tempfile::tempdir().unwrap();
    let first = SessionStore::for_test(dir.path().to_path_buf(), project());
    let second = SessionStore::for_test(
        dir.path().to_path_buf(),
        Project::from_cwd(Path::new("/tmp/projects/other")).unwrap(),
    );
    let first_record = session_record(Utc::now());
    let second_record = session_record(Utc::now());

    first.write(&first_record).unwrap();
    second.write(&second_record).unwrap();

    assert_ne!(
        first.session_path(first_record.id()).parent(),
        second.session_path(second_record.id()).parent()
    );
    assert_eq!(first.read(first_record.id()).unwrap(), first_record);
    assert_eq!(second.read(second_record.id()).unwrap(), second_record);
    assert!(matches!(
        first.read(second_record.id()),
        Err(SessionStoreError::NotFound { .. })
    ));
    assert!(matches!(
        second.read(first_record.id()),
        Err(SessionStoreError::NotFound { .. })
    ));
    assert_eq!(first.latest().unwrap(), Some(first_record));
    assert_eq!(second.latest().unwrap(), Some(second_record));
}

#[test]
fn latest_is_none_when_the_only_records_belong_to_another_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), project(), origin_at("/work/here"));
    store
        .write(&record_with_origin(
            origin_at("/work/elsewhere"),
            Utc::now(),
        ))
        .unwrap();

    assert_eq!(store.latest().unwrap(), None);
}

fn read_v5_with_origin(
    workspace_root: &str,
    launch_directory: &str,
) -> Result<SessionRecord, SessionStoreError> {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["origin"]["workspace_root"] = serde_json::json!(workspace_root);
    value["origin"]["launch_directory"] = serde_json::json!(launch_directory);
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();
    store.read(record.id())
}

#[test]
fn a_v5_origin_with_relative_paths_is_invalid() {
    assert!(matches!(
        read_v5_with_origin("/work/repo", "relative/dir"),
        Err(SessionStoreError::Parse(_))
    ));
}

#[test]
fn a_v5_origin_with_a_launch_directory_outside_the_root_is_invalid() {
    assert!(matches!(
        read_v5_with_origin("/work/repo", "/work/other"),
        Err(SessionStoreError::Parse(_))
    ));
}

#[test]
fn a_v5_origin_with_a_parent_component_is_invalid() {
    assert!(matches!(
        read_v5_with_origin("/work/repo", "/work/repo/../other"),
        Err(SessionStoreError::Parse(_))
    ));
}

#[test]
fn a_v4_record_carrying_an_origin_ignores_it_and_takes_the_handles_origin() {
    let dir = tempfile::tempdir().unwrap();
    let handle_origin = origin_at("/work/handle");
    let store = SessionStore::new(dir.path().to_path_buf(), project(), handle_origin.clone());
    let record = session_record(Utc::now());
    let mut value = serde_json::to_value(&record).unwrap();
    value["origin"] = serde_json::to_value(origin_at("/work/ignored")).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

    let read = store.read(record.id()).unwrap();
    assert_eq!(read.origin, handle_origin);
}

#[test]
fn a_v5_record_is_rewritten_with_the_handles_origin_on_recovery_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let writer = SessionStore::new(dir.path().to_path_buf(), project(), origin_at("/work/a"));
    let record = record_with_origin(origin_at("/work/a"), Utc::now());
    writer.write(&record).unwrap();
    let handle_origin = origin_at("/work/b");
    let other = SessionStore::new(dir.path().to_path_buf(), project(), handle_origin.clone());
    // A v5 record keeps its own origin on read; a later write by `other` stamps other's.
    let read = writer.read(record.id()).unwrap();
    assert_eq!(read.origin, origin_at("/work/a"));

    other
        .checkpoint_recovery(&read, read.session.clone())
        .unwrap();

    let path = other.session_path(record.id());
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(
        value["origin"],
        serde_json::to_value(&handle_origin).unwrap()
    );
}

#[test]
fn latest_skips_records_of_another_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), project(), origin_at("/work/here"));
    let here = record_with_origin(origin_at("/work/here"), Utc::now() - Duration::hours(2));
    let elsewhere = record_with_origin(origin_at("/work/elsewhere"), Utc::now());
    store.write(&here).unwrap();
    store.write(&elsewhere).unwrap();

    assert_eq!(store.latest().unwrap(), Some(here));
}
