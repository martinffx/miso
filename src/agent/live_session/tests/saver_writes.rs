use super::*;

// Saver

#[tokio::test]
async fn text_delta_publishes_do_not_write() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    wait_for_writes(&live, 1).await;
    live.update(|session| session.start_assistant_turn().unwrap());
    for _ in 0..40 {
        live.update(|session| session.append_response_text("delta "));
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 1, "streamed text is not durable");

    live.update(|session| session.finalize_assistant_turn().unwrap());
    wait_for_writes(&live, 2).await;
    let stored = live.store().read(live.session().id()).unwrap().session;
    assert_eq!(stored.turns().len(), 2);
}

#[tokio::test]
async fn a_durable_change_writes_exactly_once() {
    let (_dir, mut live, _view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    wait_for_writes(&live, 1).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 1);
    let stored = live.store().read(live.session().id()).unwrap().session;
    assert_eq!(stored.turns().len(), 1);
}

#[tokio::test]
async fn a_burst_of_changes_coalesces_into_fewer_writes() {
    let (_dir, mut live, _view) = new_live();
    for index in 0..20 {
        live.update(|session| add_finished_user_turn(session, &format!("turn {index}")));
    }
    wait_for_writes(&live, 1).await;
    tokio::time::sleep(SETTLE).await;
    let id = live.session().id();
    assert!(live.write_count() < 20, "saw {} writes", live.write_count());
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 20);
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_write_is_retried_on_the_next_change() {
    let (dir, mut live, _view) = new_live();
    let id = live.session().id();
    let path = live.store().session_path(id);
    // A symlink at the record path makes every write fail.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "x").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    live.update(|session| add_finished_user_turn(session, "first"));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 0, "the write failed");

    std::fs::remove_file(&path).unwrap();
    live.update(|session| add_finished_user_turn(session, "second"));
    wait_for_writes(&live, 1).await;
    assert_eq!(live.store().read(id).unwrap().session.turns().len(), 2);
}

#[tokio::test]
async fn drop_writes_the_last_published_session() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| add_finished_user_turn(session, "unsaved"));
    drop(live);
    let stored = store.read(id).unwrap().session;
    let Turn::User(user) = &*stored.turns()[0] else {
        panic!("expected a user turn")
    };
    assert_eq!(user.items().len(), 1);
}

#[test]
fn drop_writes_without_a_runtime() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| add_finished_user_turn(session, "unsaved"));
    drop(live);
    let stored = store.read(id).unwrap().session;
    let Turn::User(user) = &*stored.turns()[0] else {
        panic!("expected a user turn")
    };
    assert_eq!(user.items().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drop_during_an_in_flight_save_leaves_a_readable_newest_record() {
    for round in 0..30u64 {
        let (_dir, mut live, _view) = new_live();
        let id = live.session().id();
        let store = live.store().clone();
        live.update(|session| add_finished_user_turn(session, "first"));
        tokio::time::sleep(std::time::Duration::from_micros(round * 100)).await;
        live.update(|session| add_finished_user_turn(session, "second"));
        drop(live);
        assert_eq!(store.read(id).unwrap().session.turns().len(), 2);
    }
}

#[tokio::test]
async fn a_session_with_no_turns_is_never_written() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| session.set_model("openai/a/b".parse().unwrap()));
    live.begin_new_session(CallSettings::with_model("openai/c/d".parse().unwrap()));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(live.write_count(), 0);
    drop(live);
    assert!(store.read(id).is_err());
    assert!(store.latest().unwrap().is_none());
}

#[tokio::test]
async fn closed_still_resolves_while_the_saver_runs() {
    let (_dir, mut live, view) = new_live();
    live.update(|session| add_finished_user_turn(session, "hello"));
    let waiter = tokio::spawn(async move {
        live.closed().await;
        live
    });
    tokio::task::yield_now().await;
    drop(view);
    let live = tokio::time::timeout(std::time::Duration::from_secs(3), waiter)
        .await
        .expect("closed resolves although the saver follows the Session")
        .unwrap();
    wait_for_writes(&live, 1).await;
}

#[tokio::test]
async fn begin_new_session_saves_the_outgoing_session_first() {
    let (_dir, mut live, _view) = new_live();
    let old = live.session().id();
    live.update(|session| add_finished_user_turn(session, "last words"));
    live.begin_new_session(CallSettings::default());
    assert_eq!(live.store().read(old).unwrap().session.turns().len(), 1);
}
