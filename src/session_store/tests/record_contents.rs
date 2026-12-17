use super::*;
use crate::agent::types::apply_decider;
use crate::agent::types::apply_start_assistant_turn;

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

    seed_record(&store, &record);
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
    let record: StoredSession = serde_json::from_value(value).unwrap();
    seed_record(&store, &record);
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
        let record: StoredSession = serde_json::from_value(value).unwrap();
        seed_record(&store, &record);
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
    // A v5 record not imported yet: its parse is the validation under test.
    fs::create_dir_all(store.session_path(record.id()).parent().unwrap()).unwrap();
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
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "runtime", "{}")
    })
    .unwrap();
    let mut request = GateRequest::new(json!({}));
    request.approval = Some(ApprovalRequest {
        subject: crate::tool::ApprovalSubject::Other,
        title: "approve".into(),
        details: json!({}),
    });
    apply_decider(&mut session, |s| s.prepare_provider_tool(id, request)).unwrap();
    let mut record = session_record(Utc::now());
    record.session = session;
    // A v5 record not imported yet: its parse is the validation under test.
    fs::create_dir_all(store.session_path(record.id()).parent().unwrap()).unwrap();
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
    let record: StoredSession = serde_json::from_value(value).unwrap();
    assert_eq!(
        serde_json::to_value(record).unwrap()["session"]["todos"],
        serde_json::json!([])
    );
}
