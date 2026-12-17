use super::*;
use crate::agent::types::apply_decider;
use crate::agent::types::apply_start_assistant_turn;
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
    use crate::agent::types::event::{SessionEvent, SessionField};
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
    events: Vec<crate::agent::types::event::SessionEvent>,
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

fn upserted(turn: &Turn, after: Option<Uuid>) -> crate::agent::types::event::SessionEvent {
    crate::agent::types::event::SessionEvent::TurnUpserted {
        turn: crate::agent::types::TurnHeader::from(turn),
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
    let assistant = Turn::Assistant(crate::agent::types::AssistantTurn::for_test(
        crate::agent::types::TurnStatus::Finalized,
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
    use crate::agent::types::event::SessionEvent;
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
