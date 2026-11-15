use super::*;

#[test]
fn recovering_a_v4_root_with_an_unsettled_v4_child_rewrites_both_as_v5_with_the_origin() {
    let dir = tempfile::tempdir().unwrap();
    let origin = crate::project::SessionOrigin::new(
        "/tmp/handle-root".into(),
        "/tmp/handle-root/sub".into(),
    )
    .unwrap();
    let store = SessionStore::new(dir.path().into(), project(), origin.clone());
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, _) = awaiting_tool_response_session();
    let child = record_for(delegated(unfinished, root.id()), Utc::now());
    store.write(&root).unwrap();
    store.write(&child).unwrap();
    let root_path = store.session_path(root.id());
    let child_path = store.child_session_path(root.id(), child.id());
    downgrade_to_v4(&root_path);
    downgrade_to_v4(&child_path);

    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();

    for path in [&root_path, &child_path] {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(value["format"], "miso-session-v5", "{path:?}");
        assert_eq!(value["origin"], serde_json::to_value(&origin).unwrap());
    }
    assert!(
        store
            .read_child(root.id(), child.id())
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .is_settled()
    );
}

#[test]
fn recovering_a_resumed_record_keeps_the_stored_origin() {
    let dir = tempfile::tempdir().unwrap();
    let origin_at = |root: &str| {
        crate::project::SessionOrigin::new(root.into(), format!("{root}/sub").into()).unwrap()
    };
    let writer = SessionStore::new(dir.path().into(), project(), origin_at("/tmp/writer"));
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, _) = awaiting_tool_response_session();
    let child = record_for(delegated(unfinished, root.id()), Utc::now());
    writer.write(&root).unwrap();
    writer.write(&child).unwrap();
    let handle_origin = origin_at("/tmp/handle");
    let store = SessionStore::new(dir.path().into(), project(), handle_origin.clone());

    let (origin, target) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(root.id())).unwrap();
    let store = SessionStore::new(dir.path().into(), project(), origin);
    LiveSession::start(store.clone(), target.session).unwrap();

    for path in [
        store.session_path(root.id()),
        store.child_session_path(root.id(), child.id()),
    ] {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            value["origin"],
            serde_json::to_value(crate::session_store::test_origin()).unwrap(),
            "{path:?}"
        );
    }
}

#[test]
fn continue_in_a_worktree_returns_that_worktrees_latest_session_never_the_others() {
    let (tmp, repo, other) = repo_with_worktree();
    let state = tmp.path().join("state");
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(&state, &origin_a);
    let store_b = store_for(&state, &origin_b);
    let now = Utc::now();
    let in_b = record_at(&origin_b, finalized_session("b"), now - Duration::hours(1));
    let in_a = record_at(&origin_a, finalized_session("a"), now);
    store_a.write(&in_b).unwrap();
    store_a.write(&in_a).unwrap();

    let (got_origin_b, target_b) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Continue).unwrap();
    let (_, target_a) =
        LiveSession::validate_startup(&store_a, StartupSessionMode::Continue).unwrap();

    assert_eq!(target_b.session, StartupSession::Stored(in_b.id()));
    assert_eq!(got_origin_b, origin_b);
    assert_eq!(target_a.session, StartupSession::Stored(in_a.id()));
}

#[test]
fn continue_with_no_session_for_this_root_names_the_root() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(&tmp.path().join("state"), &origin_a);
    let store_b = store_for(&tmp.path().join("state"), &origin_b);
    store_a
        .write(&record_at(&origin_a, finalized_session("a"), Utc::now()))
        .unwrap();

    let err = LiveSession::validate_startup(&store_b, StartupSessionMode::Continue).unwrap_err();

    assert!(matches!(
        err,
        LiveSessionError::NoStoredSessionForWorkspaceRoot { .. }
    ));
    assert!(
        err.to_string()
            .contains(&origin_b.workspace_root().display().to_string()),
        "{err}"
    );
}

#[test]
fn resume_by_id_from_another_directory_returns_the_stored_origin() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(tmp.path(), &origin_a);
    let store_b = store_for(tmp.path(), &origin_b);
    let record = record_at(&origin_a, finalized_session("a"), Utc::now());
    store_a.write(&record).unwrap();

    let (origin, target) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Resume(record.id())).unwrap();

    assert_eq!(origin, origin_a);
    assert_eq!(target.session, StartupSession::Stored(record.id()));
}

#[test]
fn a_v4_records_target_uses_the_launch_origin() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let record = record_for(finalized_session("old"), Utc::now());
    let path = store.session_path(record.id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string(&record).unwrap()).unwrap();
    downgrade_to_v4(&path);

    let (origin, _) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(record.id())).unwrap();

    assert_eq!(&origin, store.origin());
}

#[test]
fn start_opens_the_resolved_session_even_if_a_newer_one_appears() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let chosen = record_for(finalized_session("chosen"), Utc::now());
    store.write(&chosen).unwrap();
    let (_, target) = LiveSession::validate_startup(&store, StartupSessionMode::Continue).unwrap();
    store
        .write(&record_for(
            finalized_session("newer"),
            Utc::now() + Duration::seconds(30),
        ))
        .unwrap();

    let (_live, view) = LiveSession::start(store, target.session).unwrap();

    assert_eq!(view.observe().id(), chosen.id());
}

#[test]
fn new_after_resuming_from_elsewhere_writes_with_the_live_sessions_origin() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = crate::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = crate::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(tmp.path(), &origin_a);
    let store_b = store_for(tmp.path(), &origin_b);
    let record = record_at(&origin_a, finalized_session("a"), Utc::now());
    store_a.write(&record).unwrap();
    let (origin, target) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Resume(record.id())).unwrap();
    // The store handed to `start` carries the origin `validate_startup` resolved.
    let live_store = store_for(tmp.path(), &origin);
    let (mut live, _view) = LiveSession::start(live_store.clone(), target.session).unwrap();

    let fresh = live.begin_new_session(CallSettings::default());
    live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("after new"))
            .unwrap()
    });
    drop(live);

    assert_eq!(live_store.read(fresh.id()).unwrap().origin, origin_a);
}
