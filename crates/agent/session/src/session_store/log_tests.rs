use super::*;
use crate::session_store::{StoredSession, test_origin};
use miso_core::project::SessionOrigin;
use miso_core::types::{
    AssistantTurn, Continuation, ResponseItem, SummaryTurn, ToolItem, ToolItemOrigin,
    ToolItemStatus, Turn, TurnHeader, fixture_tool_result,
};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tokio::sync::watch;

fn created(session: &Session) -> SessionEvent {
    SessionEvent::Created {
        id: session.id(),
        kind: session.kind().clone(),
        origin: SessionOrigin::new("/work".into(), "/work/src".into()).unwrap(),
        branch: Some("main".into()),
        created_at: Utc::now(),
        session: Box::new(session.clone()),
    }
}

fn upsert(turn: Turn) -> SessionEvent {
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(&turn),
        after: None,
    }
}

fn assistant(status: TurnStatus) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(
        status,
        Utc::now(),
        vec![Item::Response(ResponseItem::for_test("hello"))],
    ))
}

fn summary() -> Turn {
    Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"))
}

fn tool_item(status: ToolItemStatus) -> Box<Item> {
    Box::new(Item::Tool(
        ToolItem::fixture(
            "read",
            "{}",
            status,
            (!status.is_open()).then(|| fixture_tool_result(status, "done".into())),
        )
        .with_origin(ToolItemOrigin::provider("fc_1", "call_1".to_string())),
    ))
}

fn seed() -> Session {
    Session::with_turns_for_test(vec![])
}

struct Fixture {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("sessions")
        .join("project")
        .join("log.jsonl");
    Fixture { _dir: dir, path }
}

fn open(path: &Path) -> (SessionLog, Option<Session>) {
    SessionLog::open_writer(path, Uuid::nil(), &test_origin()).unwrap()
}

fn syncs(log: &SessionLog) -> usize {
    log.seam.syncs.load(Ordering::SeqCst)
}

fn wait_for_lines(path: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while read_log(path).map_or(0, |lines| lines.len()) < count {
        assert!(
            Instant::now() < deadline,
            "the writer never wrote {count} lines"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The first to last seq of the lines an append returned.
fn seqs(lines: Vec<LogLine>) -> std::ops::RangeInclusive<Seq> {
    lines.first().unwrap().seq..=lines.last().unwrap().seq
}

#[test]
fn a_new_log_written_by_the_writer_replays_to_the_same_session_by_value() {
    let f = fixture();
    let session = seed();
    let stop = SessionEvent::SessionSet(SessionField::Continuation(Continuation::Stopped));
    let events = vec![
        created(&session),
        upsert(assistant(TurnStatus::Finalized)),
        stop,
    ];
    let expected = events.iter().fold(Session::default(), |held, event| {
        held.update(event).unwrap()
    });

    let (mut log, replayed) = open(&f.path);
    assert!(replayed.is_none());
    let request_id = Uuid::new_v4();
    assert_eq!(seqs(log.append(Some(request_id), events).unwrap()), 1..=3);
    log.flush().unwrap();
    drop(log);

    let lines = read_log(&f.path).unwrap();
    assert_eq!(
        lines.iter().map(|line| line.seq).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(lines.iter().all(|line| line.request_id == Some(request_id)));

    let (mut log, replayed) = open(&f.path);
    assert_eq!(
        replayed.unwrap().durable_value().unwrap(),
        expected.durable_value().unwrap()
    );
    assert_eq!(
        seqs(log.append(None, vec![upsert(summary())]).unwrap()),
        4..=4
    );
}

#[test]
fn a_torn_last_line_is_truncated_and_the_log_opens() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    drop(log);
    let good_len = std::fs::metadata(&f.path).unwrap().len();
    let mut file = OpenOptions::new().append(true).open(&f.path).unwrap();
    file.write_all(br#"{"seq":2,"at":"2026-"#).unwrap();

    let (mut log, session) = open(&f.path);

    assert!(session.is_some());
    assert_eq!(std::fs::metadata(&f.path).unwrap().len(), good_len);
    assert_eq!(
        seqs(log.append(None, vec![upsert(summary())]).unwrap()),
        2..=2
    );
    log.flush().unwrap();
    assert_eq!(read_log(&f.path).unwrap().len(), 2);
}

#[test]
fn a_corrupt_middle_line_is_corrupt_and_a_seq_gap_is_a_gap() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(
        None,
        vec![created(&seed()), upsert(summary()), upsert(summary())],
    )
    .unwrap();
    log.flush().unwrap();
    drop(log);
    let text = std::fs::read_to_string(&f.path).unwrap();
    let lines: Vec<&str> = text.lines().collect();

    std::fs::write(&f.path, format!("{}\nnot json\n{}\n", lines[0], lines[2])).unwrap();
    assert!(matches!(
        SessionLog::open_writer(&f.path, Uuid::nil(), &test_origin()),
        Err(LogError::Corrupt { line: 2, .. })
    ));

    std::fs::write(&f.path, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
    assert!(matches!(
        SessionLog::open_writer(&f.path, Uuid::nil(), &test_origin()),
        Err(LogError::Gap {
            expected: 2,
            found: 3
        })
    ));
    assert!(matches!(read_log(&f.path), Err(LogError::Gap { .. })));
}

#[test]
fn a_second_writer_is_locked_out_while_read_log_still_reads() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    let id = Uuid::new_v4();

    assert!(matches!(
        SessionLog::open_writer(&f.path, id, &test_origin()),
        Err(LogError::Locked { session_id }) if session_id == id
    ));
    assert_eq!(read_log(&f.path).unwrap().len(), 1);

    drop(log);
    assert!(SessionLog::open_writer(&f.path, id, &test_origin()).is_ok());
}

#[test]
fn read_log_ignores_an_incomplete_last_line_without_touching_it() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    let mut file = OpenOptions::new().append(true).open(&f.path).unwrap();
    file.write_all(br#"{"seq":2"#).unwrap();
    let len = std::fs::metadata(&f.path).unwrap().len();

    assert_eq!(read_log(&f.path).unwrap().len(), 1);
    assert_eq!(std::fs::metadata(&f.path).unwrap().len(), len);
}

#[test]
fn fsync_follows_terminal_turn_statuses_and_settled_tools_only() {
    let f = fixture();
    let (mut log, _) = open(&f.path);

    log.append(
        None,
        vec![created(&seed()), upsert(assistant(TurnStatus::Streaming))],
    )
    .unwrap();
    wait_for_lines(&f.path, 2);
    assert_eq!(syncs(&log), 0);

    let tool_open = SessionEvent::ItemUpserted {
        turn_id: Uuid::new_v4(),
        after: None,
        item: tool_item(ToolItemStatus::Running),
    };
    log.append(None, vec![tool_open]).unwrap();
    wait_for_lines(&f.path, 3);
    assert_eq!(syncs(&log), 0);

    let tool_settled = SessionEvent::ItemUpserted {
        turn_id: Uuid::new_v4(),
        after: None,
        item: tool_item(ToolItemStatus::Completed),
    };
    log.append(None, vec![tool_settled]).unwrap();
    log.flush().unwrap();
    assert_eq!(syncs(&log), 1);

    log.append(None, vec![upsert(assistant(TurnStatus::Finalized))])
        .unwrap();
    log.flush().unwrap();
    assert_eq!(syncs(&log), 2);

    log.append(None, vec![upsert(assistant(TurnStatus::Interrupted))])
        .unwrap();
    log.flush().unwrap();
    assert_eq!(syncs(&log), 3);

    // A flush with nothing unsynced does not sync again.
    log.flush().unwrap();
    assert_eq!(syncs(&log), 3);
}

#[test]
fn flush_returns_only_after_earlier_batches_are_written() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    for _ in 0..50 {
        log.append(None, vec![upsert(summary())]).unwrap();
    }
    log.flush().unwrap();

    assert_eq!(read_log(&f.path).unwrap().len(), 50);
}

#[test]
fn a_write_error_truncates_to_the_last_good_line_and_poisons_the_log() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    let good_len = std::fs::metadata(&f.path).unwrap().len();

    log.seam.fail_next_write.store(true, Ordering::SeqCst);
    log.append(None, vec![upsert(summary())]).unwrap();

    assert!(matches!(log.flush(), Err(LogError::Poisoned)));
    assert!(matches!(
        log.append(None, vec![upsert(summary())]),
        Err(LogError::Poisoned)
    ));
    assert_eq!(std::fs::metadata(&f.path).unwrap().len(), good_len);
    assert_eq!(read_log(&f.path).unwrap().len(), 1);
}

#[test]
fn a_barrier_is_acked_for_what_came_before_it_even_when_a_later_batch_fails() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    let flusher = log.flusher().unwrap();
    // One drain cycle: the writer sees both batches and both barriers together.
    let gate = log.pause_writer_for_test();
    log.fail_write_after_for_test(1);
    log.append(None, vec![upsert(summary())]).unwrap();
    let first = flusher.begin_flush().unwrap();
    log.append(None, vec![upsert(summary())]).unwrap();
    let second = flusher.begin_flush().unwrap();
    drop(gate);

    assert!(
        first.wait().is_ok(),
        "the earlier batch was written and synced"
    );
    assert!(matches!(second.wait(), Err(LogError::Poisoned)));
    assert_eq!(read_log(&f.path).unwrap().len(), 2);
}

#[test]
fn a_barrier_queued_before_a_stop_or_discard_is_still_acked() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    let flusher = log.flusher().unwrap();
    let barrier = flusher.begin_flush().unwrap();
    drop(log);
    assert!(barrier.wait().is_ok());

    let (mut log, _) = open(&f.path);
    log.append(None, vec![upsert(summary())]).unwrap();
    let barrier = log.flusher().unwrap().begin_flush().unwrap();
    log.delete().unwrap();
    assert!(barrier.wait().is_ok());
}

#[test]
fn a_serialisation_failure_poisons_the_log() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();

    log.fail_next_serialize_for_test();
    assert!(matches!(
        log.append(None, vec![upsert(summary())]),
        Err(LogError::Io(_))
    ));
    assert!(matches!(
        log.append(None, vec![upsert(summary())]),
        Err(LogError::Poisoned)
    ));
    assert!(matches!(log.flush(), Ok(()) | Err(LogError::Poisoned)));
    assert_eq!(read_log(&f.path).unwrap().len(), 1);
}

#[test]
fn delete_removes_the_log_under_its_lock() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();

    log.delete().unwrap();

    assert!(!f.path.exists());
}

#[test]
fn files_are_private_in_private_directories_and_a_symlinked_log_is_refused() {
    let f = fixture();
    let (log, _) = open(&f.path);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&f.path), 0o600);
    assert_eq!(mode(f.path.parent().unwrap()), 0o700);
    drop(log);

    std::fs::set_permissions(&f.path, std::fs::Permissions::from_mode(0o644)).unwrap();
    drop(open(&f.path));
    assert_eq!(mode(&f.path), 0o600);

    let target = f.path.with_file_name("target.jsonl");
    let link = f.path.with_file_name("link.jsonl");
    std::fs::write(&target, "").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(matches!(
        SessionLog::open_writer(&link, Uuid::nil(), &test_origin()),
        Err(LogError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(read_log(&link).is_err());
}

const V5_FIXTURES: [&str; 8] = [
    include_str!("fixtures/minimal_root_session.json"),
    include_str!("fixtures/root_session_with_turns.json"),
    include_str!("fixtures/delegated_child_session.json"),
    include_str!("fixtures/root_session_with_shell_rules.json"),
    include_str!("fixtures/root_session_with_model.json"),
    include_str!("fixtures/root_session_with_usage.json"),
    include_str!("fixtures/root_session_with_yolo.json"),
    include_str!("fixtures/root_session_with_mcp_rules.json"),
];
const V4_FIXTURE: &str = include_str!("fixtures/v4_root_session.json");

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
fn a_created_event_after_the_first_line_is_corrupt() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed()), created(&seed())])
        .unwrap();
    log.flush().unwrap();
    drop(log);

    assert!(matches!(
        SessionLog::open_writer(&f.path, Uuid::nil(), &test_origin()),
        Err(LogError::Corrupt { line: 2, .. })
    ));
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

#[test]
fn replay_validates_the_session_once_at_the_end() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(
        None,
        vec![
            created(&seed()),
            upsert(assistant(TurnStatus::Streaming)),
            upsert(assistant(TurnStatus::AwaitingToolResponse)),
        ],
    )
    .unwrap();
    log.flush().unwrap();
    drop(log);

    assert!(matches!(
        SessionLog::open_writer(&f.path, Uuid::nil(), &test_origin()),
        Err(LogError::Apply(_))
    ));
}

#[test]
fn a_lock_on_a_replaced_or_removed_file_does_not_hold_the_path() {
    let f = fixture();
    let (log, _) = open(&f.path);
    assert!(holds_path(&log._lock, &f.path).unwrap());

    std::fs::remove_file(&f.path).unwrap();
    assert!(!holds_path(&log._lock, &f.path).unwrap());

    std::fs::write(&f.path, b"").unwrap();
    assert!(!holds_path(&log._lock, &f.path).unwrap());
}

fn raw_lines(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_multi_event_append_marks_only_its_last_line_as_the_end() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed()), upsert(summary())])
        .unwrap();
    log.append(None, vec![upsert(summary())]).unwrap();
    log.flush().unwrap();

    let ends: Vec<_> = raw_lines(&f.path)
        .iter()
        .map(|line| line.get("end").cloned())
        .collect();
    assert_eq!(ends, [None, Some(true.into()), Some(true.into())]);
}

/// Writes a log of a finished `Created` commit followed by an unfinished two-line commit.
fn log_with_unfinished_commit(f: &Fixture) -> u64 {
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    drop(log);
    let good_len = std::fs::metadata(&f.path).unwrap().len();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![upsert(summary()), upsert(summary())])
        .unwrap();
    log.flush().unwrap();
    drop(log);
    // Drop the commit's end line: the first of its two lines stays, complete.
    let text = std::fs::read_to_string(&f.path).unwrap();
    let kept: Vec<&str> = text.lines().take(2).collect();
    std::fs::write(&f.path, format!("{}\n", kept.join("\n"))).unwrap();
    good_len
}

#[test]
fn an_unfinished_trailing_commit_is_truncated_and_the_log_reopens() {
    let f = fixture();
    let good_len = log_with_unfinished_commit(&f);

    let (mut log, session) = open(&f.path);

    assert!(session.is_some());
    assert_eq!(std::fs::metadata(&f.path).unwrap().len(), good_len);
    assert_eq!(
        seqs(log.append(None, vec![upsert(summary())]).unwrap()),
        2..=2
    );
    log.flush().unwrap();
    drop(log);
    assert_eq!(read_log(&f.path).unwrap().len(), 2);
    let (log, _) = open(&f.path);
    drop(log);
    assert_eq!(read_log(&f.path).unwrap().len(), 2);
}

#[test]
fn read_log_ignores_an_unfinished_trailing_commit_while_a_writer_holds_the_lock() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    let mut file = OpenOptions::new().append(true).open(&f.path).unwrap();
    let mut line = serde_json::to_vec(&LogLine {
        seq: 2,
        at: Utc::now(),
        request_id: None,
        end: false,
        event: upsert(summary()),
    })
    .unwrap();
    line.push(b'\n');
    file.write_all(&line).unwrap();
    let len = std::fs::metadata(&f.path).unwrap().len();

    assert_eq!(read_log(&f.path).unwrap().len(), 1);
    assert_eq!(std::fs::metadata(&f.path).unwrap().len(), len);
    drop(log);
}

#[test]
fn a_log_created_by_open_syncs_its_directory_and_an_existing_log_does_not() {
    let dir_syncs = |log: &SessionLog| log.seam.dir_syncs.load(Ordering::SeqCst);
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.flush().unwrap();
    assert_eq!(dir_syncs(&log), 1);
    drop(log);

    let (log, session) = open(&f.path);
    log.flush().unwrap();

    assert!(session.is_some());
    assert_eq!(dir_syncs(&log), 0);
}

#[test]
fn a_deleted_log_can_be_created_again_at_once() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    log.append(None, vec![created(&seed())]).unwrap();
    log.delete().unwrap();

    let (_again, session) = open(&f.path);

    assert!(session.is_none());
}

#[test]
fn the_latest_origin_overrides_the_one_created_logged() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    let replaced = SessionOrigin::new("/work".into(), "/work/moved".into()).unwrap();
    let logged = SessionOrigin::new("/work".into(), "/work/src".into()).unwrap();
    log.append(None, vec![created(&seed())]).unwrap();
    assert_eq!(latest_origin(&read_log_after(&log, &f.path)), Some(&logged));
    log.append(
        None,
        vec![SessionEvent::SessionSet(SessionField::Origin(
            replaced.clone(),
        ))],
    )
    .unwrap();

    assert_eq!(
        latest_origin(&read_log_after(&log, &f.path)),
        Some(&replaced)
    );
}

fn read_log_after(log: &SessionLog, path: &Path) -> Vec<LogLine> {
    log.flush().unwrap();
    read_log(path).unwrap()
}

#[test]
fn a_request_with_two_rejections_keeps_the_first_after_a_reopen() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    let request_id = Uuid::new_v4();
    log.append(None, vec![created(&seed())]).unwrap();
    log.append(
        Some(request_id),
        vec![
            SessionEvent::Rejected {
                reason: Rejection::NotWaiting,
            },
            SessionEvent::Rejected {
                reason: Rejection::AlreadyDecided,
            },
        ],
    )
    .unwrap();
    log.flush().unwrap();
    drop(log);

    let (mut log, _) = open(&f.path);

    assert_eq!(
        log.take_requests().get(&request_id),
        Some(&Reply::Rejected {
            reason: Rejection::NotWaiting
        })
    );
}

#[test]
fn stored_rejection_variants_round_trip_through_a_reopen() {
    let f = fixture();
    let (mut log, _) = open(&f.path);
    let config_locked = Uuid::new_v4();
    let unknown_mode = Uuid::new_v4();
    log.append(None, vec![created(&seed())]).unwrap();
    log.append(
        Some(config_locked),
        vec![SessionEvent::Rejected {
            reason: Rejection::ConfigLocked {
                key: "theme".into(),
                var: "MISO_THEME".into(),
            },
        }],
    )
    .unwrap();
    log.append(
        Some(unknown_mode),
        vec![SessionEvent::Rejected {
            reason: Rejection::UnknownMode("plan-x".into()),
        }],
    )
    .unwrap();
    log.flush().unwrap();
    drop(log);

    let (mut log, _) = open(&f.path);
    let replies = log.take_requests();

    assert_eq!(
        replies.get(&config_locked),
        Some(&Reply::Rejected {
            reason: Rejection::ConfigLocked {
                key: "theme".into(),
                var: "MISO_THEME".into(),
            },
        })
    );
    assert_eq!(
        replies.get(&unknown_mode),
        Some(&Reply::Rejected {
            reason: Rejection::UnknownMode("plan-x".into()),
        })
    );
}

/// Two writers sharing one failure channel: an older writer's failure must not stand in for a
/// newer Session's, and a newer failure must replace an older unread one.
#[test]
fn a_stale_writer_failure_does_not_suppress_a_newer_sessions_failure() {
    let dir = tempfile::tempdir().unwrap();
    let old_id = Uuid::new_v4();
    let new_id = Uuid::new_v4();
    let (failure, receiver) = watch::channel(None);
    let (mut old, _) = SessionLog::open_writer_with_failure(
        &dir.path().join("old.jsonl"),
        old_id,
        &test_origin(),
        failure.clone(),
        1,
    )
    .unwrap();
    let (mut new, _) = SessionLog::open_writer_with_failure(
        &dir.path().join("new.jsonl"),
        new_id,
        &test_origin(),
        failure.clone(),
        2,
    )
    .unwrap();
    old.append(None, vec![created(&seed())]).unwrap();
    new.append(None, vec![created(&seed())]).unwrap();
    old.flush().unwrap();
    new.flush().unwrap();

    // The old Session's writer fails first; its unread failure sits in the slot.
    old.fail_write_after_for_test(0);
    old.append(None, vec![upsert(assistant(TurnStatus::Finalized))])
        .unwrap();
    assert!(old.flush().is_err());
    assert_eq!(
        receiver
            .borrow()
            .clone()
            .map(|(generation, id, _)| (generation, id)),
        Some((1, old_id))
    );

    // The new Session's failure must replace it, not be suppressed by it.
    new.fail_write_after_for_test(0);
    new.append(None, vec![upsert(assistant(TurnStatus::Finalized))])
        .unwrap();
    assert!(new.flush().is_err());
    assert_eq!(
        receiver
            .borrow()
            .clone()
            .map(|(generation, id, _)| (generation, id)),
        Some((2, new_id))
    );
}

/// The reverse order: an older writer that fails after a newer failure is already published never
/// overwrites it.
#[test]
fn an_older_writer_failure_never_overwrites_a_newer_unread_one() {
    let dir = tempfile::tempdir().unwrap();
    let old_id = Uuid::new_v4();
    let new_id = Uuid::new_v4();
    let (failure, receiver) = watch::channel(None);
    let (mut old, _) = SessionLog::open_writer_with_failure(
        &dir.path().join("old.jsonl"),
        old_id,
        &test_origin(),
        failure.clone(),
        1,
    )
    .unwrap();
    let (mut new, _) = SessionLog::open_writer_with_failure(
        &dir.path().join("new.jsonl"),
        new_id,
        &test_origin(),
        failure.clone(),
        2,
    )
    .unwrap();
    old.append(None, vec![created(&seed())]).unwrap();
    new.append(None, vec![created(&seed())]).unwrap();
    old.flush().unwrap();
    new.flush().unwrap();

    new.fail_write_after_for_test(0);
    new.append(None, vec![upsert(assistant(TurnStatus::Finalized))])
        .unwrap();
    assert!(new.flush().is_err());
    assert_eq!(
        receiver
            .borrow()
            .clone()
            .map(|(generation, id, _)| (generation, id)),
        Some((2, new_id))
    );

    old.fail_write_after_for_test(0);
    old.append(None, vec![upsert(assistant(TurnStatus::Finalized))])
        .unwrap();
    assert!(old.flush().is_err());
    assert_eq!(
        receiver
            .borrow()
            .clone()
            .map(|(generation, id, _)| (generation, id)),
        Some((2, new_id)),
        "the older writer must not overwrite the newer failure"
    );
}

#[test]
fn active_plan_replays_and_clears() {
    use miso_core::identity::Same;
    use miso_core::types::ActivePlan;
    let f = fixture();
    let (mut log, _) = open(&f.path);
    let initial = seed();
    let active = ActivePlan::try_from("cozy-tofu-test.md".to_string()).unwrap();
    let mut events = vec![created(&initial)];
    events.extend_from_slice(initial.set_active_plan(Some(active.clone())).events());
    log.append(None, events).unwrap();
    log.flush().unwrap();
    drop(log);
    let (mut log, resumed) = open(&f.path);
    let resumed = resumed.unwrap();
    assert!(!initial.same(&resumed));
    assert_eq!(resumed.active_plan(), Some(&active));
    assert_eq!(resumed.logged_snapshot().active_plan(), Some(&active));
    log.append(None, resumed.set_active_plan(None).events().to_vec())
        .unwrap();
    log.flush().unwrap();
    drop(log);
    assert!(open(&f.path).1.unwrap().active_plan().is_none());
}
