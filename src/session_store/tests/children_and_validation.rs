use super::*;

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
