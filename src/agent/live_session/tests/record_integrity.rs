use super::*;

#[test]
fn a_panic_inside_update_never_saves_the_partial_change() {
    use crate::agent::todo::{TodoItem, TodoStatus};
    let todo = |content: &str| TodoItem {
        content: content.into(),
        status: TodoStatus::Todo,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut live, view) = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("hello"))
            .unwrap();
        session.replace_todos(vec![todo("published")]).unwrap();
    });
    let id = view.observe().id();

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        live.update(|session| {
            session.replace_todos(vec![todo("half applied")]).unwrap();
            panic!("closure fails after mutating");
        })
    }));
    assert!(panicked.is_err());
    drop(live);

    let stored = store.read(id).unwrap().session;
    assert_eq!(stored.todos().len(), 1);
    assert_eq!(stored.todos()[0].content, "published");
}

#[cfg(unix)]
#[test]
fn a_failed_resume_leaves_the_record_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let parent = record_for(finalized_session("launch"), Utc::now() - Duration::hours(1));
    let child = record_for(delegated(Session::new(), parent.id()), Utc::now());
    store.write(&parent).unwrap();
    store.write(&child).unwrap();
    // The store refuses to write through a symlink, so recovering the unsettled child fails.
    let child_path = store.child_session_path(parent.id(), child.id());
    let elsewhere = dir.path().join("child-copy.json");
    std::fs::rename(&child_path, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &child_path).unwrap();
    let parent_path = store.session_path(parent.id());
    let before = std::fs::read(&parent_path).unwrap();

    let started = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()));
    let failed = started.is_err();
    drop(started);

    assert!(failed, "recovery should fail on the symlinked child record");
    assert_eq!(std::fs::read(&parent_path).unwrap(), before);
}

#[tokio::test]
async fn a_root_that_loses_its_last_turn_leaves_no_resumable_record() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let rejected = live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap()
    });
    live.flush().await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 1);

    live.update(|session| session.reject_user_turn(rejected).unwrap());
    live.acknowledge_restorations(id, &[rejected]).unwrap();
    live.flush().await;
    assert!(live.store().read(id).is_err());
    assert!(live.store().latest().unwrap().is_none());

    // A later turn is saved again, as a new record for the same Session.
    live.update(|session| add_finished_user_turn(session, "again"));
    live.flush().await;
    assert_eq!(live.store().latest().unwrap().unwrap().id(), id);
}

#[tokio::test]
async fn acknowledging_a_restoration_never_writes_an_empty_root() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let rejected = live.update(|session| {
        let turn = session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap();
        session.reject_user_turn(turn).unwrap();
        turn
    });
    live.acknowledge_restorations(id, &[rejected]).unwrap();
    live.flush().await;
    assert!(live.store().latest().unwrap().is_none());
}

#[tokio::test]
async fn acknowledging_a_recovered_restoration_removes_the_turnless_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = session
        .create_pending_user_turn(UserMessage::new("recover @missing.txt"))
        .unwrap();
    session.start_user_turn_materialization(turn).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (mut live, view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = view.observe();
    assert!(resumed.turns().is_empty());
    assert!(
        store.read(record.id()).is_ok(),
        "recovery should leave a turnless record on disk"
    );

    live.acknowledge_restorations(record.id(), &[turn]).unwrap();
    live.flush().await;
    assert!(store.latest().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn a_failed_first_child_write_is_not_retried_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let path = store.child_session_path(parent, child.id());
    // A symlink at the record path makes the write fail.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "x").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    let result = LiveSession::start_child_with(store.clone(), child.clone(), |saved, first| {
        let written = saved.write(first);
        // The failure was transient; a retry on drop would now succeed.
        std::fs::remove_file(&path).unwrap();
        written
    });
    assert!(result.is_err());
    assert!(
        store.read_child(parent, child.id()).is_err(),
        "a spawn that failed must leave no child record"
    );
    assert!(!path.exists());
}

#[tokio::test]
async fn a_live_only_publish_keeps_a_recovered_record_until_its_restoration_is_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = session
        .create_pending_user_turn(UserMessage::new("recover @missing.txt"))
        .unwrap();
    session.start_user_turn_materialization(turn).unwrap();
    let record = record_for(session, Utc::now());
    store.write(&record).unwrap();

    let (mut live, view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let initial = view.observe();
    live.publish(&initial);
    live.flush().await;
    let kept = store.read(record.id()).unwrap();
    assert_eq!(kept.session.pending_restorations().len(), 1);

    live.acknowledge_restorations(record.id(), &[turn]).unwrap();
    live.flush().await;
    assert!(store.read(record.id()).is_err());
}

#[tokio::test]
async fn a_saver_wake_after_clear_does_not_rewrite_the_old_record() {
    let (_dir, mut live, view) = new_live();
    let id = live.session().id();
    live.update(|session| add_finished_user_turn(session, "kept"));
    live.flush().await;
    tokio::time::sleep(SETTLE).await;
    let before = live.store().read(id).unwrap();
    // A saver write lands in the gap between the lock release and the fresh publish.
    *live.saver.clear_gap.lock().unwrap() = Some(Box::new(|saver| saver.lock().write_latest()));
    live.begin_new_session(CallSettings::default());
    live.flush().await;
    let after = live.store().read(id).unwrap();
    assert_eq!(after.created_at, before.created_at);
    assert_eq!(after.updated_at, before.updated_at);
    assert_ne!(view.observe().id(), id);
    assert!(live.store().read(view.observe().id()).is_err());
}

#[tokio::test]
async fn a_late_queued_write_never_replaces_a_newer_published_session() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    live.update(|session| add_finished_user_turn(session, "one"));
    live.flush().await;
    tokio::time::sleep(SETTLE).await;
    let writes = live.write_count();
    let reached = Arc::new(tokio::sync::Notify::new());
    let proceed = Arc::new(tokio::sync::Notify::new());
    *live.saver.wake_gap.lock().unwrap() = Some((Arc::clone(&reached), Arc::clone(&proceed)));
    live.update(|session| add_finished_user_turn(session, "two"));
    // The saver woke for "two" and has not taken the lock; "three" is published first.
    tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
        .await
        .expect("the saver never woke for the second write");
    live.update(|session| add_finished_user_turn(session, "three"));
    // Park the saver's next wake so only the write for "two"'s wake lands before the read.
    *live.saver.wake_gap.lock().unwrap() = Some((
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    ));
    proceed.notify_one();
    wait_for_writes(&live, writes + 1).await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 3);
}

#[tokio::test]
async fn a_turnless_root_is_only_rewritten_while_restorations_are_pending() {
    // No record is created for a turnless root, even one holding restorations.
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    live.update(|session| {
        let turn = session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap();
        session.reject_user_turn(turn).unwrap();
    });
    live.flush().await;
    assert!(live.store().read(id).is_err());

    // An existing record is rewritten to hold the restorations, then removed on acknowledgment.
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let rejected = live.update(|session| {
        session
            .create_pending_user_turn(UserMessage::new("@missing.txt"))
            .unwrap()
    });
    live.flush().await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 1);
    live.update(|session| session.reject_user_turn(rejected).unwrap());
    live.flush().await;
    let rewritten = live.store().read(id).unwrap();
    assert!(rewritten.session.turns().is_empty());
    assert_eq!(rewritten.session.pending_restorations().len(), 1);

    live.acknowledge_restorations(id, &[rejected]).unwrap();
    live.flush().await;
    assert!(live.store().read(id).is_err());
}

#[tokio::test]
async fn live_only_changes_do_not_write() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    live.flush().await;
    let writes = live.write_count();
    live.update(|session| {
        session
            .live_mut()
            .set_tool_progress(Uuid::new_v4(), progress())
    });
    live.flush().await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), writes);
}
