use super::*;
use crate::session_store::log::SessionLog;

#[test]
fn a_panic_inside_a_change_never_commits_the_partial_change() {
    use crate::agent::todo::{TodoItem, TodoStatus};
    let todo = |content: &str| TodoItem {
        content: content.into(),
        status: TodoStatus::Todo,
    };
    let dir = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test(dir.path().to_path_buf(), project()).keeping(&dir);
    let mut live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("hello")))
            .unwrap();
        draft
            .apply_decider(|s| s.replace_todos(vec![todo("published")]))
            .unwrap();
    });
    let id = live.session().id();

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        live.change(|draft| {
            draft
                .apply_decider(|s| s.replace_todos(vec![todo("half applied")]))
                .unwrap();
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
fn a_failed_resume_leaves_the_root_log_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let parent = record_for(finalized_session("launch"), Utc::now() - Duration::hours(1));
    let child = record_for(delegated(Session::new(), parent.id()), Utc::now());
    seed_record(&store, &parent);
    seed_record(&store, &child);
    // Another writer holds the unsettled child's log, so recovering it fails.
    let (held, _) = SessionLog::open_writer(
        &store.child_log_path(parent.id(), child.id()),
        child.id(),
        store.origin(),
    )
    .unwrap();
    let parent_path = store.log_path(parent.id());
    let before = std::fs::read(&parent_path).unwrap();

    let started = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()));
    let failed = started.is_err();
    drop(started);
    drop(held);

    assert!(failed, "recovery should fail on the locked child log");
    assert_eq!(std::fs::read(&parent_path).unwrap(), before);
}

#[tokio::test]
async fn a_root_that_loses_its_last_turn_leaves_no_resumable_log() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let rejected = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    live.flush().await.unwrap();
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 1);

    live.change(|draft| {
        draft
            .apply_decider(|s| s.reject_user_turn(rejected))
            .unwrap()
    });
    live.acknowledge_restorations(id, &[rejected])
        .await
        .unwrap();
    live.flush().await.unwrap();
    assert!(live.store().read(id).is_err());
    assert!(live.store().latest().unwrap().is_none());

    // A later turn is logged again, as a new log for the same Session.
    live.change(|draft| add_finished_user_turn(draft, "again"));
    live.flush().await.unwrap();
    assert_eq!(live.store().latest().unwrap().unwrap().id(), id);
}

#[tokio::test]
async fn acknowledging_a_restoration_never_writes_an_empty_root() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let rejected = live.change(|draft| {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap();
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
        turn
    });
    live.acknowledge_restorations(id, &[rejected])
        .await
        .unwrap();
    live.flush().await.unwrap();
    assert!(live.store().latest().unwrap().is_none());
}

#[tokio::test]
async fn acknowledging_a_recovered_restoration_removes_the_turnless_log() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("recover @missing.txt"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn)).unwrap();
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let mut live =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = live.session().clone();
    assert!(resumed.turns().is_empty());
    assert!(
        store.read(record.id()).is_ok(),
        "recovery should leave a turnless log on disk"
    );

    live.acknowledge_restorations(record.id(), &[turn])
        .await
        .unwrap();
    live.flush().await.unwrap();
    assert!(store.latest().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn a_failed_first_child_write_leaves_no_child_log() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let path = store.child_log_path(parent, child.id());
    // A symlink at the log path makes the write fail.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "x").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    let result = LiveSession::start_child(store.clone(), child.clone());

    assert!(result.is_err());
    assert!(
        store.read_child(parent, child.id()).is_err(),
        "a spawn that failed must leave no child log"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"x");
}

#[tokio::test]
async fn an_in_memory_only_commit_keeps_a_recovered_log_until_its_restoration_is_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("recover @missing.txt"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn)).unwrap();
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let mut live =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(record.id())).unwrap();
    live.change(|draft| draft.live_mut().set_mode("plan"));
    live.flush().await.unwrap();
    let kept = store.read(record.id()).unwrap();
    assert_eq!(kept.session.pending_restorations().len(), 1);

    live.acknowledge_restorations(record.id(), &[turn])
        .await
        .unwrap();
    live.flush().await.unwrap();
    assert!(store.read(record.id()).is_err());
}

#[tokio::test]
async fn a_turnless_root_has_a_log_only_while_restorations_are_pending() {
    // No log is created for a turnless root, even one holding restorations.
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    live.change(|draft| {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap();
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    live.flush().await.unwrap();
    assert!(live.store().read(id).is_err());

    // An existing log keeps the restorations, then is removed on acknowledgment.
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let rejected = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    live.flush().await.unwrap();
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 1);
    live.change(|draft| {
        draft
            .apply_decider(|s| s.reject_user_turn(rejected))
            .unwrap()
    });
    live.flush().await.unwrap();
    let rewritten = live.store().read(id).unwrap();
    assert!(rewritten.session.turns().is_empty());
    assert_eq!(rewritten.session.pending_restorations().len(), 1);

    live.acknowledge_restorations(id, &[rejected])
        .await
        .unwrap();
    live.flush().await.unwrap();
    assert!(live.store().read(id).is_err());
}

#[tokio::test]
async fn live_only_changes_write_nothing() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.flush().await.unwrap();
    let lines = log_lines(live.store(), id).len();
    live.change(|draft| {
        draft
            .live_mut()
            .set_tool_progress(Uuid::new_v4(), progress())
    });
    live.flush().await.unwrap();
    assert_eq!(log_lines(live.store(), id).len(), lines);
}

#[tokio::test]
async fn acknowledging_a_restoration_of_an_earlier_session_is_a_one_shot_append() {
    let (_dir, mut earlier) = new_live();
    let old = earlier.session().id();
    let rejected = earlier.change(|draft| {
        let first = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("kept")))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(first))
            .unwrap();
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    earlier.change(|draft| {
        draft
            .apply_decider(|s| s.reject_user_turn(rejected))
            .unwrap()
    });
    let store = earlier.store().clone();
    drop(earlier);
    let mut live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    assert_eq!(
        live.store()
            .read(old)
            .unwrap()
            .session
            .pending_restorations()
            .len(),
        1
    );

    live.acknowledge_restorations(old, &[rejected])
        .await
        .unwrap();

    let after = live.store().read(old).unwrap().session;
    assert!(after.pending_restorations().is_empty());
    assert_eq!(after.turns().len(), 1);
}

#[tokio::test]
async fn acknowledging_on_a_locked_earlier_session_keeps_the_restoration_queued() {
    let (_dir, mut earlier) = new_live();
    let old = earlier.session().id();
    let rejected = earlier.change(|draft| {
        let first = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("kept")))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(first))
            .unwrap();
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    earlier.change(|draft| {
        draft
            .apply_decider(|s| s.reject_user_turn(rejected))
            .unwrap()
    });
    let store = earlier.store().clone();
    drop(earlier);
    let mut live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    // Another process holds the earlier Session.
    let store = live.store().clone();
    let (held, _) = SessionLog::open_writer(&store.log_path(old), old, store.origin()).unwrap();

    let result = live.acknowledge_restorations(old, &[rejected]).await;

    assert!(matches!(result, Err(LiveSessionError::Locked { session_id }) if session_id == old));
    drop(held);
    assert_eq!(
        store
            .read(old)
            .unwrap()
            .session
            .pending_restorations()
            .len(),
        1
    );
}
