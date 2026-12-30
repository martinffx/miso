//! Importing a Session stored as a whole-file record.

use super::*;

const V5_FIXTURES: [&str; 8] = [
    include_str!("../fixtures/minimal_root_session.json"),
    include_str!("../fixtures/root_session_with_turns.json"),
    include_str!("../fixtures/delegated_child_session.json"),
    include_str!("../fixtures/root_session_with_shell_rules.json"),
    include_str!("../fixtures/root_session_with_model.json"),
    include_str!("../fixtures/root_session_with_usage.json"),
    include_str!("../fixtures/root_session_with_yolo.json"),
    include_str!("../fixtures/root_session_with_mcp_rules.json"),
];
const V4_FIXTURE: &str = include_str!("../fixtures/v4_root_session.json");

/// Writes `contents` as `<id>.json` and returns the log path beside it.
fn stage(f: &Fixture, contents: &str) -> (PathBuf, Uuid) {
    let record = parse_record(contents, &test_origin()).unwrap();
    let json = f.path.with_file_name(format!("{}.json", record.id()));
    std::fs::create_dir_all(json.parent().unwrap()).unwrap();
    std::fs::write(&json, contents).unwrap();
    (json.with_extension("jsonl"), record.id())
}

fn lines_of(path: &Path) -> Vec<LogLine> {
    read_log(path).unwrap()
}

#[test]
fn each_golden_fixture_imports_into_a_one_line_created_log_equal_by_value() {
    for fixture_json in V5_FIXTURES.into_iter().chain([V4_FIXTURE]) {
        let f = fixture();
        let (log_path, id) = stage(&f, fixture_json);
        let expected: StoredSession = parse_record(fixture_json, &test_origin()).unwrap();

        let (log, session) = SessionLog::open_writer(&log_path, id, &test_origin()).unwrap();
        drop(log);

        let lines = lines_of(&log_path);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].seq, 1);
        assert!(matches!(lines[0].event, SessionEvent::Created { .. }));
        assert_eq!(
            session.unwrap().durable_value().unwrap(),
            expected.session.durable_value().unwrap()
        );
        let replayed = replay(&lines).unwrap().unwrap();
        assert_eq!(
            replayed.durable_value().unwrap(),
            expected.session.durable_value().unwrap()
        );
    }
}

#[test]
fn after_import_the_json_is_gone_and_reopening_reads_only_the_log() {
    let f = fixture();
    let (log_path, id) = stage(&f, V5_FIXTURES[1]);
    let json = log_path.with_extension("json");

    drop(SessionLog::open_writer(&log_path, id, &test_origin()).unwrap());
    assert!(!json.exists());

    let (log, session) = SessionLog::open_writer(&log_path, id, &test_origin()).unwrap();
    drop(log);
    assert!(session.is_some());
    assert_eq!(lines_of(&log_path).len(), 1);
    assert!(!json.exists());
}

#[test]
fn a_v4_import_takes_the_handle_origin_and_a_v5_import_keeps_its_own() {
    let handle = SessionOrigin::new("/handle".into(), "/handle/here".into()).unwrap();
    let created_origin = |fixture_json: &str| {
        let f = fixture();
        let (log_path, id) = stage(&f, fixture_json);
        drop(SessionLog::open_writer(&log_path, id, &handle).unwrap());
        match &lines_of(&log_path)[0].event {
            SessionEvent::Created { origin, .. } => origin.clone(),
            other => panic!("expected Created, got {other:?}"),
        }
    };

    assert_eq!(created_origin(V4_FIXTURE), handle);
    let own =
        SessionOrigin::new("/tmp/projects/miso".into(), "/tmp/projects/miso/sub".into()).unwrap();
    assert_eq!(created_origin(V5_FIXTURES[0]), own);
}

#[test]
fn a_child_json_beside_its_log_imports_the_same_way() {
    let f = fixture();
    let (log_path, id) = stage(&f, V5_FIXTURES[2]);

    let (log, session) = SessionLog::open_writer(&log_path, id, &test_origin()).unwrap();
    drop(log);

    assert!(session.is_some());
    assert!(!log_path.with_extension("json").exists());
}

#[test]
fn an_unparseable_json_fails_with_import_and_stays_in_place() {
    let f = fixture();
    let (log_path, id) = stage(&f, V5_FIXTURES[0]);
    let json = log_path.with_extension("json");
    std::fs::write(&json, "{ not json").unwrap();

    let result = SessionLog::open_writer(&log_path, id, &test_origin());

    assert!(matches!(result, Err(LogError::Import(_))));
    assert_eq!(std::fs::read_to_string(&json).unwrap(), "{ not json");
    assert!(!log_path.exists());
}

#[test]
fn seed_log_stores_root_and_child_sessions_as_logs_that_replay_by_value() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::session_store::SessionStore::for_test(
        dir.path().to_path_buf(),
        miso_core::project::Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap(),
    );
    let root = seed();
    let child = Session::delegated(
        Default::default(),
        miso_core::types::DelegationMetadata::new(
            root.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            miso_core::types::DelegatedAssignment {
                provenance: miso_core::types::AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    );

    seed_log(&store, &root);
    seed_log(&store, &child);

    for (session, path) in [
        (&root, store.session_path(root.id())),
        (&child, store.child_session_path(root.id(), child.id())),
    ] {
        let lines = lines_of(&path.with_extension("jsonl"));
        assert_eq!(lines.len(), 1);
        let replayed = replay(&lines).unwrap().unwrap();
        assert_eq!(
            replayed.durable_value().unwrap(),
            session.durable_value().unwrap()
        );
    }
}

#[test]
fn a_torn_fragment_beside_a_json_imports_to_one_line_and_reopens_cleanly() {
    let f = fixture();
    let (log_path, id) = stage(&f, V5_FIXTURES[1]);
    std::fs::write(&log_path, br#"{"seq":1,"at":"2026-"#).unwrap();

    let (mut log, session) = SessionLog::open_writer(&log_path, id, &test_origin()).unwrap();
    assert!(session.is_some());
    log.append(None, vec![upsert(summary())]).unwrap();
    log.flush().unwrap();
    drop(log);

    assert_eq!(lines_of(&log_path).len(), 2);
    let (log, session) = SessionLog::open_writer(&log_path, id, &test_origin()).unwrap();
    drop(log);
    assert!(session.is_some());
    assert_eq!(lines_of(&log_path).len(), 2);
}

#[test]
fn an_import_keeps_the_records_updated_at_as_the_created_lines_at() {
    let f = fixture();
    let (log_path, id) = stage(&f, V5_FIXTURES[1]);
    let expected = parse_record(V5_FIXTURES[1], &test_origin())
        .unwrap()
        .updated_at;

    drop(SessionLog::open_writer(&log_path, id, &test_origin()).unwrap());

    assert_eq!(lines_of(&log_path)[0].at, expected);
}

#[test]
fn a_stale_json_beside_a_log_with_lines_is_removed() {
    let f = fixture();
    let (log_path, id) = stage(&f, V5_FIXTURES[1]);
    drop(SessionLog::open_writer(&log_path, id, &test_origin()).unwrap());
    let json = log_path.with_extension("json");
    std::fs::write(&json, V5_FIXTURES[1]).unwrap();

    drop(SessionLog::open_writer(&log_path, id, &test_origin()).unwrap());

    assert!(!json.exists());
    assert_eq!(lines_of(&log_path).len(), 1);
}
