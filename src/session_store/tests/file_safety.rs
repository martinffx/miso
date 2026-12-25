use super::*;

#[cfg(unix)]
#[test]
fn session_store_repairs_private_unix_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());

    seed_record(&store, &record);

    let path = store.log_path(record.id());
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
    fs::set_permissions(&path, fs::Permissions::from_mode(0o4600)).unwrap();

    store.read(record.id()).unwrap();

    assert_eq!(
        fs::metadata(project_dir).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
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
fn latest_returns_none_when_project_directory_is_missing_on_unix() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());

    assert_eq!(store.latest().unwrap(), None);
}

/// A log seeded in another store and made world-readable, with a symlink to it where `store`
/// keeps that Session's log. Returns the record's id and the target.
#[cfg(unix)]
fn symlinked_log(dir: &Path, store: &SessionStore) -> (Uuid, PathBuf) {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let record = session_record(Utc::now());
    let other = SessionStore::for_test(dir.join("other"), project());
    seed_record(&other, &record);
    let target = other.log_path(record.id());
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let link = store.log_path(record.id());
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    fs::set_permissions(link.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&target, link).unwrap();
    (record.id(), target)
}

#[cfg(unix)]
#[test]
fn read_rejects_symlinked_log_files_without_repairing_the_target() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let (id, target) = symlinked_log(dir.path(), &store);

    assert!(matches!(store.read(id), Err(SessionStoreError::Io(_))));
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[cfg(unix)]
#[test]
fn latest_rejects_symlinked_log_files_without_repairing_the_target() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let (_, target) = symlinked_log(dir.path(), &store);

    assert!(matches!(store.latest(), Err(SessionStoreError::Io(_))));
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[cfg(unix)]
#[test]
fn a_log_locked_by_another_writer_is_left_untouched() {
    use crate::session_store::log::{LogError, SessionLog};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("root"), project());
    let record = session_record(Utc::now());
    seed_record(&store, &record);
    let path = store.log_path(record.id());
    let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    let open = || SessionLog::open_writer(&path, record.id(), store.origin());
    let holder = open().unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

    assert!(matches!(open(), Err(LogError::Locked { .. })));
    assert_eq!(mode(), 0o640);

    drop(holder);
    drop(open().unwrap());
    assert_eq!(mode(), 0o600);
}
