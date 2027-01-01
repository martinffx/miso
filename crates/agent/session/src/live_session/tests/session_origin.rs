use super::*;
use miso_core::types::event::SessionEvent;

#[test]
fn recovering_a_v4_root_with_an_unsettled_v4_child_imports_both_as_logs_with_the_origin() {
    let dir = tempfile::tempdir().unwrap();
    let origin = miso_core::project::SessionOrigin::new(
        "/tmp/handle-root".into(),
        "/tmp/handle-root/sub".into(),
    )
    .unwrap();
    let store = SessionStore::new(dir.path().into(), project(), origin.clone());
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, _) = awaiting_tool_response_session();
    let child = record_for(delegated(unfinished, root.id()), Utc::now());
    // A v4 record on disk, as an older Miso left it.
    for record in [&root, &child] {
        let path = match record.session.kind() {
            SessionKind::Root { .. } => store.session_path(record.id()),
            SessionKind::Delegated(_) => store.child_session_path(root.id(), record.id()),
        };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string(record).unwrap()).unwrap();
        downgrade_to_v4(&path);
    }

    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();

    for (path, id) in [
        (store.log_path(root.id()), root.id()),
        (store.child_log_path(root.id(), child.id()), child.id()),
    ] {
        let lines = crate::session_store::log::read_log(&path).unwrap();
        let SessionEvent::Created {
            origin: created, ..
        } = &lines[0].event
        else {
            panic!("{path:?} starts with Created");
        };
        assert_eq!(created, &origin, "{path:?}");
        assert!(!path.with_extension("json").exists(), "{id}: imported");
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
        miso_core::project::SessionOrigin::new(root.into(), format!("{root}/sub").into()).unwrap()
    };
    let writer = SessionStore::new(dir.path().into(), project(), origin_at("/tmp/writer"));
    let root = record_for(finalized_session("root"), Utc::now());
    let (unfinished, _) = awaiting_tool_response_session();
    let child = record_for(delegated(unfinished, root.id()), Utc::now());
    seed_record(&writer, &root);
    seed_record(&writer, &child);
    let handle_origin = origin_at("/tmp/handle");
    let store = SessionStore::new(dir.path().into(), project(), handle_origin.clone());

    let (origin, target) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(root.id())).unwrap();
    let store = SessionStore::new(dir.path().into(), project(), origin);
    LiveSession::start(store.clone(), target.session).unwrap();

    for path in [
        store.log_path(root.id()),
        store.child_log_path(root.id(), child.id()),
    ] {
        let lines = crate::session_store::log::read_log(&path).unwrap();
        let SessionEvent::Created { origin, .. } = &lines[0].event else {
            panic!("{path:?} starts with Created");
        };
        assert_eq!(origin, &crate::session_store::test_origin(), "{path:?}");
    }
}

#[test]
fn continue_in_a_worktree_returns_that_worktrees_latest_session_never_the_others() {
    let (tmp, repo, other) = repo_with_worktree();
    let state = tmp.path().join("state");
    let origin_a = miso_core::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = miso_core::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(&state, &origin_a);
    let store_b = store_for(&state, &origin_b);
    let now = Utc::now();
    let in_b = record_at(&origin_b, finalized_session("b"), now - Duration::hours(1));
    let in_a = record_at(&origin_a, finalized_session("a"), now);
    seed_record(&store_a, &in_b);
    seed_record(&store_a, &in_a);

    let (got_origin_b, target_b) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Continue).unwrap();
    let (_, target_a) =
        LiveSession::validate_startup(&store_a, StartupSessionMode::Continue).unwrap();

    assert!(matches!(target_b.session, StartupSession::Stored { id, .. } if id == in_b.id()));
    assert_eq!(got_origin_b, origin_b);
    assert!(matches!(target_a.session, StartupSession::Stored { id, .. } if id == in_a.id()));
}

#[test]
fn continue_with_no_session_for_this_root_names_the_root() {
    let (tmp, repo, other) = repo_with_worktree();
    let origin_a = miso_core::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = miso_core::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(&tmp.path().join("state"), &origin_a);
    let store_b = store_for(&tmp.path().join("state"), &origin_b);
    seed_record(
        &store_a,
        &record_at(&origin_a, finalized_session("a"), Utc::now()),
    );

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
    let origin_a = miso_core::project::SessionOrigin::from_launch(&repo).unwrap();
    let origin_b = miso_core::project::SessionOrigin::from_launch(&other).unwrap();
    let store_a = store_for(tmp.path(), &origin_a);
    let store_b = store_for(tmp.path(), &origin_b);
    let record = record_at(&origin_a, finalized_session("a"), Utc::now());
    seed_record(&store_a, &record);

    let (origin, target) =
        LiveSession::validate_startup(&store_b, StartupSessionMode::Resume(record.id())).unwrap();

    assert_eq!(origin, origin_a);
    assert!(matches!(target.session, StartupSession::Stored { id, .. } if id == record.id()));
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
    seed_record(&store, &chosen);
    let (_, target) = LiveSession::validate_startup(&store, StartupSessionMode::Continue).unwrap();
    seed_record(
        &store,
        &record_for(
            finalized_session("newer"),
            Utc::now() + Duration::seconds(30),
        ),
    );

    let live = LiveSession::start(store, target.session).unwrap();

    assert_eq!(live.session().id(), chosen.id());
}

#[test]
fn a_resumed_session_whose_origin_was_replaced_logs_the_replacement_once() {
    let dir = tempfile::tempdir().unwrap();
    let origin = |launch: &str| {
        miso_core::project::SessionOrigin::new("/tmp/w".into(), format!("/tmp/w/{launch}").into())
            .unwrap()
    };
    let writer = SessionStore::new(dir.path().into(), project(), origin("gone"));
    let record = record_at(&origin("gone"), finalized_session("root"), Utc::now());
    seed_record(&writer, &record);
    let replaced = SessionStore::new(dir.path().into(), project(), origin("here"));

    let live =
        LiveSession::start_mode(replaced.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    drop(live);
    let live =
        LiveSession::start_mode(replaced.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    drop(live);

    let lines = log_lines(&replaced, record.id());
    let sets: Vec<_> = lines
        .iter()
        .filter(|line| {
            matches!(
                line.event,
                SessionEvent::SessionSet(miso_core::types::event::SessionField::Origin(_))
            )
        })
        .collect();
    assert_eq!(sets.len(), 1, "a restart with the same origin logs nothing");
    assert_eq!(replaced.read(record.id()).unwrap().origin, origin("here"));
    assert_eq!(replaced.latest().unwrap().unwrap().origin, origin("here"));
}

#[test]
fn an_empty_start_with_no_log_makes_a_session_under_the_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let id = Uuid::new_v4();

    let live = LiveSession::start_mode(store, StartupSessionMode::Empty(id)).unwrap();

    assert_eq!(live.session().id(), id);
    assert!(live.session().is_root_without_turns());
    assert!(!dir.path().join("sessions").exists());
}

#[test]
fn an_empty_start_resumes_the_log_under_the_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let record = record_for(finalized_session("kept"), Utc::now());
    seed_record(&store, &record);

    let live = LiveSession::start_mode(store, StartupSessionMode::Empty(record.id())).unwrap();

    assert_eq!(live.session().turns().len(), record.session.turns().len());
}

/// As a resume, which finds nothing of another Project's: its log is neither read nor written.
#[test]
fn an_empty_start_does_not_open_the_log_of_another_project() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let record = record_for(finalized_session("theirs"), Utc::now());
    seed_record(&store, &record);
    let other = SessionStore::for_test(
        dir.path().into(),
        Project::from_cwd(elsewhere.path()).unwrap(),
    );

    let live = LiveSession::start_mode(other, StartupSessionMode::Empty(record.id())).unwrap();

    assert!(live.session().turns().is_empty());
}
