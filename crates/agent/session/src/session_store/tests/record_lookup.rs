use super::*;
use miso_core::project::SessionOrigin;
use miso_core::types::apply_decider;
use miso_core::types::apply_start_assistant_turn;
use std::io::Write;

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
    let round_trip: StoredSession = serde_json::from_str(&json).unwrap();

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
    let record: StoredSession = serde_json::from_value(serde_json::json!({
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
    apply_start_assistant_turn(&mut record.session).unwrap();
    apply_decider(&mut record.session, |s| {
        s.append_provider_tool_call("p", "c", "retired_tool", "{}")
    })
    .unwrap();
    // A v5 record not imported yet: its parse is the validation under test.
    let path = store.session_path(record.id());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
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

    seed_record(&store, &newer);
    seed_record(&store, &older);

    let latest = store.latest().unwrap().unwrap();
    assert_eq!(latest.id(), newer.id());
}

#[test]
fn resume_lookup_requires_exact_full_uuid_within_one_project() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    seed_record(&store, &record);

    let loaded = store.read(record.id()).unwrap();
    assert_eq!(loaded.id(), record.id());
    assert!(store.read(Uuid::new_v4()).is_err());
}

#[test]
fn read_reports_missing_session_files_as_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    seed_record(&store, &record);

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

    seed_record(&store, &record);

    assert!(store.log_path(record.id()).exists());
}

fn seeded_at(store: &SessionStore, session: &Session) {
    crate::session_store::log::seed_log(store, session);
}

fn log_store(dir: &tempfile::TempDir, root: &str) -> SessionStore {
    SessionStore::new(dir.path().to_path_buf(), project(), origin_at(root))
}

fn append_at(store: &SessionStore, session: &Session, at: DateTime<Utc>) {
    use miso_core::types::event::{SessionEvent, SessionField};
    let path = store.session_path(session.id()).with_extension("jsonl");
    let mut line = crate::session_store::log::read_log(&path)
        .unwrap()
        .remove(0);
    line.seq = 2;
    line.at = at;
    line.event = SessionEvent::SessionSet(SessionField::Todos(imbl::Vector::new()));
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", serde_json::to_string(&line).unwrap()).unwrap();
}

#[test]
fn latest_from_logs_picks_the_newest_last_line_for_this_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let (older, newer) = (
        session_record(Utc::now()).session,
        session_record(Utc::now()).session,
    );
    seeded_at(&store, &older);
    seeded_at(&store, &newer);
    // `older` was created first but is written last.
    append_at(&store, &older, Utc::now() + Duration::seconds(30));

    let latest = store.latest().unwrap().unwrap();
    assert_eq!(latest.id(), older.id());
    assert_eq!(latest.origin, store.origin().clone());
    assert!(latest.updated_at > latest.created_at);
}

#[test]
fn latest_from_logs_ignores_other_roots_and_reports_only_unsupported_files() {
    let dir = tempfile::tempdir().unwrap();
    let other = log_store(&dir, "/work/b");
    seeded_at(&other, &session_record(Utc::now()).session);
    let store = log_store(&dir, "/work/a");
    assert!(store.latest().unwrap().is_none());

    let old = store.session_path(Uuid::new_v4());
    fs::write(&old, r#"{"format":"miso-session-v3"}"#).unwrap();
    assert!(matches!(
        store.latest(),
        Err(SessionStoreError::OnlyUnsupportedSessions { count: 1 })
    ));

    let own = session_record(Utc::now()).session;
    seeded_at(&store, &own);
    assert_eq!(store.latest().unwrap().unwrap().id(), own.id());
}

#[test]
fn latest_from_logs_skips_a_log_with_an_unparseable_first_line() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = session_record(Utc::now()).session;
    seeded_at(&store, &good);
    fs::write(
        store.session_path(Uuid::new_v4()).with_extension("jsonl"),
        "not json\n",
    )
    .unwrap();

    assert_eq!(store.latest().unwrap().unwrap().id(), good.id());
}

#[test]
fn latest_ignores_a_corrupt_line_past_the_first_in_another_roots_log() {
    let dir = tempfile::tempdir().unwrap();
    let other = log_store(&dir, "/work/b");
    let broken = session_record(Utc::now()).session;
    seeded_at(&other, &broken);
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(other.log_path(broken.id()))
        .unwrap();
    writeln!(file, "not json").unwrap();
    let store = log_store(&dir, "/work/a");
    let good = session_record(Utc::now()).session;
    seeded_at(&store, &good);

    assert_eq!(store.latest().unwrap().unwrap().id(), good.id());
}

#[test]
fn latest_falls_back_when_the_newest_log_does_not_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = session_record(Utc::now()).session;
    seeded_at(&store, &good);
    let newer = session_record(Utc::now()).session;
    seeded_at(&store, &newer);
    // A second `Created` probes fine and is written last, but the log does not replay.
    let path = store.log_path(newer.id());
    let mut line = crate::session_store::log::read_log(&path)
        .unwrap()
        .remove(0);
    line.seq = 2;
    line.at = Utc::now() + Duration::seconds(30);
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", serde_json::to_string(&line).unwrap()).unwrap();

    assert_eq!(store.latest().unwrap().unwrap().id(), good.id());
}

#[test]
fn reading_a_log_works_while_another_handle_holds_the_writer_lock() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = session_record(Utc::now()).session;
    seeded_at(&store, &session);
    let (_writer, _) = crate::session_store::log::SessionLog::open_writer(
        &store.session_path(session.id()).with_extension("jsonl"),
        session.id(),
        store.origin(),
    )
    .unwrap();

    assert_eq!(store.read(session.id()).unwrap().id(), session.id());
    assert_eq!(store.latest().unwrap().unwrap().id(), session.id());
    assert!(matches!(
        store.read(Uuid::new_v4()),
        Err(SessionStoreError::NotFound { .. })
    ));
}

fn latest_beside_a_damaged_log(damage: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    let json = store.session_path(record.id());
    fs::create_dir_all(json.parent().unwrap()).unwrap();
    fs::write(&json, serde_json::to_string(&record).unwrap()).unwrap();
    fs::write(json.with_extension("jsonl"), damage).unwrap();

    assert_eq!(store.latest().unwrap().unwrap().id(), record.id());
}

#[test]
fn latest_finds_a_v5_record_beside_an_empty_log() {
    latest_beside_a_damaged_log(b"");
}

#[test]
fn latest_finds_a_v5_record_beside_a_log_torn_before_its_first_commit() {
    latest_beside_a_damaged_log(b"{\"seq\":1,\"at\":\"2026-");
}

#[test]
fn a_log_that_does_not_open_with_created_is_corrupt_and_never_read_as_its_record() {
    use miso_core::types::event::{SessionEvent, SessionField};
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let record = session_record(Utc::now());
    seed_record(&store, &record);
    let log = store.log_path(record.id());
    let mut line = crate::session_store::log::read_log(&log).unwrap().remove(0);
    line.event = SessionEvent::SessionSet(SessionField::Todos(imbl::Vector::new()));
    fs::write(&log, serde_json::to_string(&line).unwrap() + "\n").unwrap();
    fs::write(
        store.session_path(record.id()),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();

    let error = store.read(record.id()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the first event must be Created"),
        "{error}"
    );
    assert_eq!(store.latest().unwrap(), None);
}

#[test]
fn latest_survives_files_that_vanish_while_it_scans() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = session_record(Utc::now()).session;
    seeded_at(&store, &good);
    let project_dir = store.log_path(good.id()).parent().unwrap().to_path_buf();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                for ext in ["jsonl", "json"] {
                    let path = project_dir.join(format!("{}.{ext}", Uuid::new_v4()));
                    fs::write(&path, "").unwrap();
                    fs::remove_file(&path).unwrap();
                }
            }
        });
        let found: Vec<_> = (0..500)
            .map(|_| store.latest().map(|found| found.map(|record| record.id())))
            .collect();
        done.store(true, Ordering::Relaxed);
        for result in found {
            assert_eq!(result.unwrap(), Some(good.id()));
        }
    });
}

/// Runs `scan` over and over while another Client imports a v5 record into its log, for many
/// records, and hands each result to `check` with the record.
fn scan_during_imports<T>(scan: impl Fn(&SessionStore) -> T, check: impl Fn(T, &StoredSession)) {
    use std::sync::atomic::{AtomicBool, Ordering};
    for _ in 0..40 {
        let dir = tempfile::tempdir().unwrap();
        let store = log_store(&dir, "/work/a");
        let record = record_with_origin(store.origin().clone(), Utc::now());
        stage_record(&store, &record);
        let imported = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let log = store.log_path(record.id());
                let opened = crate::session_store::log::SessionLog::open_writer(
                    &log,
                    record.id(),
                    store.origin(),
                );
                imported.store(true, Ordering::Release);
                opened.unwrap();
            });
            while !imported.load(Ordering::Acquire) {
                check(scan(&store), &record);
            }
        });
    }
}

#[test]
fn latest_finds_a_session_while_another_client_imports_it() {
    scan_during_imports(SessionStore::latest, |found, record| {
        assert_eq!(found.unwrap().map(|found| found.id()), Some(record.id()));
    });
}

#[test]
fn list_shows_a_session_once_while_another_client_imports_it() {
    scan_during_imports(SessionStore::list, |listed, record| {
        let ids: Vec<_> = listed.unwrap().iter().map(|listed| listed.id).collect();
        assert_eq!(ids, [record.id()]);
    });
}

/// What a listing reads of the log: whether it has turns, and its title.
fn probe(store: &SessionStore, session: &Session) -> (bool, Option<String>) {
    let probe = crate::session_store::log::probe_log(&store.log_path(session.id()))
        .unwrap()
        .unwrap();
    (probe.has_turns, probe.title)
}

/// Appends `events` as one commit to the log of `session`.
fn append_events(
    store: &SessionStore,
    session: &Session,
    events: Vec<miso_core::types::event::SessionEvent>,
) {
    let path = store.log_path(session.id());
    let lines = crate::session_store::log::read_log(&path).unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    let count = events.len();
    for (index, event) in events.into_iter().enumerate() {
        let mut line = lines[0].clone();
        line.seq = lines.len() as u64 + index as u64 + 1;
        line.end = index + 1 == count;
        line.event = event;
        writeln!(file, "{}", serde_json::to_string(&line).unwrap()).unwrap();
    }
}

fn upserted(turn: &Turn, after: Option<Uuid>) -> miso_core::types::event::SessionEvent {
    miso_core::types::event::SessionEvent::TurnUpserted {
        turn: miso_core::types::TurnHeader::from(turn),
        after,
    }
}

fn user_turn(texts: &[&str]) -> Turn {
    Turn::User(UserTurn::for_test(
        Uuid::new_v4(),
        Utc::now(),
        texts,
        UserTurnStatus::Done,
    ))
}

#[test]
fn probe_of_a_log_with_no_turns_reports_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = Session::default();
    seeded_at(&store, &session);

    assert_eq!(probe(&store, &session), (false, None));
}

#[test]
fn probe_counts_turns_inside_created_and_titles_from_the_first_user_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = session_record(Utc::now()).session;
    seeded_at(&store, &session);

    assert_eq!(probe(&store, &session), (true, Some("hello".to_string())));
}

#[test]
fn probe_title_is_the_first_user_turn_in_session_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = Session::default();
    seeded_at(&store, &session);
    let assistant = Turn::Assistant(miso_core::types::AssistantTurn::for_test(
        miso_core::types::TurnStatus::Finalized,
        Utc::now(),
        vec![],
    ));
    let second = user_turn(&["second"]);
    let first = user_turn(&["first", "and more"]);
    append_events(
        &store,
        &session,
        vec![
            upserted(&assistant, None),
            upserted(&second, Some(assistant.id())),
            // Logged last, placed first.
            upserted(&first, None),
        ],
    );

    assert_eq!(
        probe(&store, &session),
        (true, Some("first\n\nand more".to_string()))
    );
}

#[test]
fn probe_title_follows_a_replaced_turn_and_ignores_a_removed_one() {
    use miso_core::types::event::SessionEvent;
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = Session::default();
    seeded_at(&store, &session);
    let first = user_turn(&["first"]);
    let second = user_turn(&["second"]);
    append_events(
        &store,
        &session,
        vec![upserted(&first, None), upserted(&second, Some(first.id()))],
    );
    // The same turn id logged again with other text replaces it where it stands.
    let Turn::User(held) = &first else {
        unreachable!()
    };
    let edited = Turn::User(UserTurn::for_test(
        held.id(),
        held.started_at(),
        &["edited"],
        UserTurnStatus::Done,
    ));
    append_events(&store, &session, vec![upserted(&edited, None)]);
    assert_eq!(probe(&store, &session).1.as_deref(), Some("edited"));

    append_events(
        &store,
        &session,
        vec![SessionEvent::TurnRemoved {
            turn_id: first.id(),
        }],
    );
    assert_eq!(probe(&store, &session).1.as_deref(), Some("second"));

    append_events(
        &store,
        &session,
        vec![SessionEvent::TurnRemoved {
            turn_id: second.id(),
        }],
    );
    assert_eq!(probe(&store, &session), (false, None));
}

/// A Session that opens with Approve and clear context's turn.
fn building(markdown: &str) -> Session {
    let message = miso_core::types::UserMessage {
        plan: Some(miso_core::types::ApprovedPlan {
            path: "/plans/draft.md".into(),
            markdown: markdown.into(),
            note: None,
        }),
        ..miso_core::types::UserMessage::new("Implement the approved plan at /plans/draft.md.")
    };
    let mut session = Session::default();
    miso_core::types::apply_decider(&mut session, |s| s.create_pending_user_turn(message)).unwrap();
    session
}

#[test]
fn a_clean_context_build_is_listed_under_its_plans_subject() {
    for (markdown, title) in [
        ("# Cache the listing\n\nSteps.", "Cache the listing"),
        ("Steps only.", "draft.md"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = log_store(&dir, "/work/a");
        let session = Session::default();
        seeded_at(&store, &session);
        append_events(
            &store,
            &session,
            vec![upserted(&building(markdown).turns()[0], None)],
        );
        let mut record = record_with_origin(store.origin().clone(), Utc::now());
        record.session = building(markdown);
        stage_record(&store, &record);

        let listed: Vec<_> = store.list().unwrap().into_iter().map(|l| l.title).collect();

        // The log and the record not imported yet.
        assert_eq!(listed, [Some(title.to_string()), Some(title.to_string())]);
    }
}

#[test]
fn probe_reads_turns_of_a_log_whose_session_cannot_be_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = session_record(Utc::now()).session;
    seeded_at(&store, &session);
    // A second `Created` makes the log unreplayable but not unprobeable.
    let path = store.log_path(session.id());
    let mut line = crate::session_store::log::read_log(&path)
        .unwrap()
        .remove(0);
    line.seq = 2;
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", serde_json::to_string(&line).unwrap()).unwrap();
    assert!(store.read(session.id()).is_err());

    assert_eq!(probe(&store, &session), (true, Some("hello".to_string())));
}

/// `latest` over a lone log whose line `edit` changes: the log is probed, competes, and its
/// replay error is what `latest` returns.
fn latest_errors_for_a_log_edited(edit: impl FnOnce(&mut serde_json::Value, &mut Vec<String>)) {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let session = session_record(Utc::now()).session;
    seeded_at(&store, &session);
    let path = store.log_path(session.id());
    let mut first: serde_json::Value =
        serde_json::from_str(fs::read_to_string(&path).unwrap().lines().next().unwrap()).unwrap();
    let mut later = Vec::new();
    edit(&mut first, &mut later);
    let mut contents = first.to_string() + "\n";
    for line in later {
        contents += &(line + "\n");
    }
    fs::write(&path, contents).unwrap();

    assert!(store.latest().is_err());
}

#[test]
fn latest_still_reports_the_replay_error_of_a_log_with_an_unreadable_created_turn() {
    latest_errors_for_a_log_edited(|first, _| {
        first["event"]["session"]["turns"] = serde_json::json!([{ "Bogus": {} }]);
    });
}

#[test]
fn latest_still_reports_the_replay_error_of_a_log_with_an_unreadable_logged_turn() {
    latest_errors_for_a_log_edited(|first, later| {
        let mut line = first.clone();
        line["seq"] = 2.into();
        line["event"] = serde_json::json!({ "type": "TurnUpserted", "turn": { "Bogus": {} } });
        later.push(line.to_string());
    });
}

fn store_in(dir: &tempfile::TempDir, project_cwd: &str, root: &str) -> SessionStore {
    SessionStore::new(
        dir.path().to_path_buf(),
        Project::from_cwd(Path::new(project_cwd)).unwrap(),
        origin_at(root),
    )
}

/// A root with a turn, last written at `updated_at`, in `store`.
fn seed_root(store: &SessionStore, updated_at: DateTime<Utc>) -> Uuid {
    let record = record_with_origin(store.origin().clone(), updated_at);
    seed_record(store, &record);
    record.id()
}

fn ids(listed: Vec<ListedSession>) -> Vec<Uuid> {
    listed.into_iter().map(|listed| listed.id).collect()
}

fn listed_all(dir: &tempfile::TempDir) -> Vec<Uuid> {
    ids(SessionStore::list_all(dir.path()).unwrap())
}

#[test]
fn list_gives_id_launch_directory_title_and_updated_time() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let updated_at = Utc::now();
    let id = seed_root(&store, updated_at);
    let expected = vec![ListedSession {
        id,
        launch_directory: "/work/a/sub".into(),
        title: Some("hello".to_string()),
        updated_at,
    }];

    assert_eq!(store.list().unwrap(), expected);
    assert_eq!(SessionStore::list_all(dir.path()).unwrap(), expected);
}

#[test]
fn list_is_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let now = Utc::now();
    let middle = seed_root(&store, now);
    let oldest = seed_root(&store, now - Duration::seconds(10));
    let newest = seed_root(&store, now + Duration::seconds(10));

    assert_eq!(ids(store.list().unwrap()), vec![newest, middle, oldest]);
    assert_eq!(listed_all(&dir), vec![newest, middle, oldest]);
}

#[test]
fn list_keeps_only_sessions_launched_from_the_stores_directory() {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_root(&log_store(&dir, "/work/a"), Utc::now());
    seed_root(&log_store(&dir, "/work/b"), Utc::now());
    let workspace_root = |root: &str| {
        let origin = miso_core::project::SessionOrigin::new(root.into(), root.into()).unwrap();
        SessionStore::new(dir.path().to_path_buf(), project(), origin)
    };

    assert_eq!(ids(log_store(&dir, "/work/a").list().unwrap()), vec![a]);
    // The Workspace Root is not the Launch Directory.
    assert!(workspace_root("/work/a").list().unwrap().is_empty());
}

#[test]
fn list_all_covers_every_project_and_list_only_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let now = Utc::now();
    let one = store_in(&dir, "/tmp/projects/one", "/work/a");
    let two = store_in(&dir, "/tmp/projects/two", "/work/a");
    let first = seed_root(&one, now);
    let second = seed_root(&two, now + Duration::seconds(5));

    assert_eq!(listed_all(&dir), vec![second, first]);
    assert_eq!(ids(one.list().unwrap()), vec![first]);
}

#[test]
fn list_skips_an_unreadable_log_and_lists_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = seed_root(&store, Utc::now());
    fs::write(store.log_path(Uuid::new_v4()), "not json\n").unwrap();

    assert_eq!(ids(store.list().unwrap()), vec![good]);
    assert_eq!(listed_all(&dir), vec![good]);
}

fn stage_record(store: &SessionStore, record: &StoredSession) -> PathBuf {
    let json = store.session_path(record.id());
    fs::create_dir_all(json.parent().unwrap()).unwrap();
    fs::write(&json, serde_json::to_string(record).unwrap()).unwrap();
    json
}

#[test]
fn list_includes_a_v5_record_not_imported_yet() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let record = record_with_origin(store.origin().clone(), Utc::now());
    stage_record(&store, &record);
    let expected = vec![ListedSession {
        id: record.id(),
        launch_directory: "/work/a/sub".into(),
        title: Some("hello".to_string()),
        updated_at: record.updated_at,
    }];

    assert_eq!(store.list().unwrap(), expected);
    assert_eq!(SessionStore::list_all(dir.path()).unwrap(), expected);
}

#[test]
fn list_gives_a_v4_record_the_origin_of_the_directory_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let record = session_record(Utc::now());
    downgrade_to_v4(&stage_record(&store, &record));

    let listed = store.list().unwrap();
    assert_eq!(ids(listed.clone()), vec![record.id()]);
    assert_eq!(listed[0].launch_directory, PathBuf::from("/work/a/sub"));
    // Another directory of the same Project has its own origin, and so does another Project.
    let other_dir = SessionOrigin::new("/work/a".into(), "/work/a/other".into()).unwrap();
    let asked_elsewhere = SessionStore::new(dir.path().to_path_buf(), project(), other_dir);
    assert_eq!(
        asked_elsewhere.list().unwrap()[0].launch_directory,
        PathBuf::from("/work/a/other")
    );
    assert!(
        store_in(&dir, "/tmp/projects/two", "/work/a")
            .list()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn list_all_leaves_out_a_v4_record_even_if_it_carries_an_origin() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = seed_root(&store, Utc::now());
    let record = session_record(Utc::now());
    let json = stage_record(&store, &record);
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&json).unwrap()).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    fs::write(&json, value.to_string()).unwrap();

    assert_eq!(listed_all(&dir), vec![good]);
}

#[test]
fn list_skips_an_unsupported_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = seed_root(&store, Utc::now());
    fs::write(
        store.session_path(Uuid::new_v4()),
        r#"{"format":"miso-session-v3"}"#,
    )
    .unwrap();

    assert_eq!(ids(store.list().unwrap()), vec![good]);
    assert_eq!(listed_all(&dir), vec![good]);
}

#[test]
fn list_leaves_out_children_and_roots_without_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let root = seed_root(&store, Utc::now());
    seeded_at(&store, &Session::default());
    let child = delegated_session(root);
    seed_record(
        &store,
        &StoredSession::new(store.origin().clone(), None, Utc::now(), Utc::now(), child),
    );

    assert_eq!(ids(store.list().unwrap()), vec![root]);
    assert_eq!(listed_all(&dir), vec![root]);
}

#[test]
fn list_of_a_store_with_no_sessions_directory_is_empty() {
    let dir = tempfile::tempdir().unwrap();

    assert!(SessionStore::list_all(dir.path()).unwrap().is_empty());
    assert!(log_store(&dir, "/work/a").list().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn list_skips_a_symlinked_log_and_record_and_leaves_their_targets_alone() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let store = log_store(&dir, "/work/a");
    let good = seed_root(&store, Utc::now());
    let record = session_record(Utc::now());
    let target = dir.path().join("target");
    fs::write(&target, serde_json::to_string(&record).unwrap()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&target, store.log_path(Uuid::new_v4())).unwrap();
    symlink(&target, store.session_path(Uuid::new_v4())).unwrap();

    assert_eq!(ids(store.list().unwrap()), vec![good]);
    assert_eq!(listed_all(&dir), vec![good]);
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o644
    );
}
