use super::*;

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
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&record).unwrap()).unwrap();
    downgrade_to_v4(&path);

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
    let fixture = include_str!("../fixtures/v4_root_session.json");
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
