use super::*;

#[test]
fn observe_returns_the_latest_published_session_after_a_burst() {
    let (_dir, mut live, view) = new_live();
    for index in 0..25 {
        live.change(|draft| draft.set_model(format!("openai/model/{index}").parse().unwrap()));
    }
    let observed = view.observe();
    assert_eq!(observed.settings().model.model(), "model/24");
    assert_eq!(observed, *live.session());
}

#[test]
fn a_real_change_publishes_exactly_once() {
    let (_dir, mut live, view) = new_live();
    let mut woken = subscribe(&live);
    let before = view.observe();
    live.change(|draft| {
        draft.set_model("openai/a/b".parse().unwrap());
        draft.set_model("openai/c/d".parse().unwrap());
    });
    assert!(woken.has_changed().unwrap());
    woken.borrow_and_update();
    assert!(!woken.has_changed().unwrap(), "one publish per update call");
    let after = view.observe();
    assert!(!before.same(&after));
    assert_eq!(after.settings().model.model(), "c/d");
}

#[test]
fn a_no_op_update_publishes_nothing() {
    let (_dir, mut live, view) = new_live();
    let woken = subscribe(&live);
    let before = view.observe();
    live.change(|_| {});
    let mode = live.session().live().mode().to_string();
    live.change(|draft| draft.live_mut().set_mode(&mode));
    assert!(!woken.has_changed().unwrap());
    assert!(before.same(&view.observe()));
}

#[tokio::test]
async fn no_op_changes_write_nothing_more() {
    let (_dir, mut live, _view) = new_live();
    let id = live.session().id();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.flush().await.unwrap();
    let lines = log_lines(live.store(), id).len();
    for _ in 0..10 {
        live.change(|_| {});
    }
    live.flush().await.unwrap();
    assert_eq!(log_lines(live.store(), id).len(), lines);
}

#[test]
fn an_update_returning_err_without_a_change_publishes_nothing() {
    let (_dir, mut live, view) = new_live();
    let woken = subscribe(&live);
    let before = view.observe();
    let result: Result<(), &str> = live.change(|_| Err("nothing applied"));
    assert!(result.is_err());
    assert!(!woken.has_changed().unwrap());
    assert!(before.same(&view.observe()));
}

#[test]
fn an_update_returning_err_after_a_partial_change_still_publishes() {
    let (_dir, mut live, view) = new_live();
    let result: Result<(), &str> = live.change(|draft| {
        draft.set_model("openai/a/b".parse().unwrap());
        Err("failed after a step")
    });
    assert!(result.is_err());
    assert_eq!(view.observe().settings().model.model(), "a/b");
}

#[test]
fn a_live_only_change_publishes() {
    let (_dir, mut live, view) = new_live();
    let before = view.observe();
    let id = Uuid::new_v4();
    live.change(|draft| draft.live_mut().set_tool_progress(id, progress()));
    assert!(!before.same(&view.observe()));
}

#[tokio::test]
async fn live_state_is_never_written_to_the_log() {
    let (_dir, mut live, _view) = new_live();
    live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("hi")))
            .unwrap()
    });
    live.change(|draft| draft.live_mut().set_mode("plan-mode"));
    let session = live.session().clone();
    assert_eq!(session.live().mode(), "plan-mode");
    live.flush().await.unwrap();
    let stored = live.store().read(session.id()).unwrap().session;
    assert_eq!(stored.live().mode(), "");
    assert!(
        !serde_json::to_string(&session)
            .unwrap()
            .contains("revision")
    );
}

#[tokio::test]
async fn wait_for_resolves_when_the_predicate_becomes_true() {
    let (_dir, mut live, mut view) = new_live();
    let waiter = tokio::spawn(async move {
        let held = view
            .wait_for(|session| session.settings().model.model() == "model/3")
            .await;
        (held, view.observe().settings().model.model().to_string())
    });
    for index in 1..=3 {
        tokio::task::yield_now().await;
        live.change(|draft| draft.set_model(format!("openai/model/{index}").parse().unwrap()));
    }
    let (held, model) = tokio::time::timeout(std::time::Duration::from_secs(3), waiter)
        .await
        .expect("wait_for resolves")
        .unwrap();
    assert!(held);
    assert_eq!(model, "model/3");
}

#[tokio::test]
async fn closed_resolves_when_the_last_view_is_dropped() {
    let (_dir, live, view) = new_live();
    let second = view.clone();
    let closed = tokio::spawn(async move {
        live.closed().await;
        live
    });
    drop(view);
    tokio::task::yield_now().await;
    assert!(!closed.is_finished(), "one view is still held");
    drop(second);
    let live = tokio::time::timeout(std::time::Duration::from_secs(3), closed)
        .await
        .expect("closed resolves once every view is dropped")
        .unwrap();
    drop(live);
}

#[test]
fn view_reports_closed_once_the_live_session_is_gone() {
    let (_dir, live, view) = new_live();
    assert!(!view.is_closed());
    drop(live);
    assert!(view.is_closed());
}

#[test]
fn start_child_creates_and_persists_the_child_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let (live, view) = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    assert_eq!(store.read_child(parent, child.id()).unwrap().session, child);
    assert_eq!(view.observe(), child);
    assert_eq!(live.session(), &child);
}

#[tokio::test]
async fn begin_new_session_publishes_the_fresh_session() {
    let (_dir, mut live, view) = new_live();
    let old_id = view.observe().id();
    let fresh = live
        .begin_new_session(CallSettings::with_model(
            "openai/custom/model".parse().unwrap(),
        ))
        .await;
    let observed = view.observe();
    assert_ne!(observed.id(), old_id);
    assert_eq!(observed.id(), fresh.id());
}

#[tokio::test]
async fn wait_for_reports_false_when_the_live_session_is_dropped_first() {
    let (_dir, live, mut view) = new_live();
    drop(live);
    assert!(!view.wait_for(|session| session.turns().len() > 5).await);
}
