use super::*;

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
