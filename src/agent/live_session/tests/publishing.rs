use super::*;

#[tokio::test]
async fn a_follower_holds_the_latest_session_after_a_burst() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    let mut follower = Follower::attach(&live).await;
    for index in 0..25 {
        live.change(|draft| add_finished_user_turn(draft, &format!("turn {index}")));
    }
    let observed = follower.session().clone();
    assert_eq!(observed.turns().len(), 26);
    assert_eq!(observed, *live.session());
}

#[tokio::test]
async fn a_real_change_publishes_exactly_once() {
    let (_dir, mut live) = new_live();
    // A root with no turns has no log, so its changes reach no Feed: give it one.
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    let mut follower = Follower::attach(&live).await;
    let before = live.session().clone();
    live.change(|draft| {
        draft.set_model("openai/a/b".parse().unwrap());
        draft.set_model("openai/c/d".parse().unwrap());
    });
    let sent = follower.catch_up();
    assert!(
        matches!(sent.as_slice(), [SessionUpdate::Committed(_)]),
        "one publish per update call: {sent:?}"
    );
    assert!(follower.catch_up().is_empty(), "nothing more follows");
    let after = live.session().clone();
    assert!(!before.same(&after));
    assert_eq!(after.settings().model.model(), "c/d");
}

#[tokio::test]
async fn a_no_op_update_sends_no_update_on_the_feed() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    let mut follower = Follower::attach(&live).await;
    let before = live.session().clone();
    live.change(|_| {});
    assert!(
        follower.catch_up().is_empty(),
        "a no-op change sends nothing"
    );
    // `live_mut` never emits to the Feed, so `before.same` is the pin for this half.
    let mode = live.session().live().mode().to_string();
    live.change(|draft| draft.live_mut().set_mode(&mode));
    assert!(before.same(live.session()));

    // A real edit is then the very next update the Feed sends.
    live.change(|draft| draft.emit(crate::agent::types::LiveChange::Mode("plan".into())));
    let sent = follower.catch_up();
    assert!(
        matches!(sent.as_slice(), [SessionUpdate::Live { .. }]),
        "{sent:?}"
    );
}

#[tokio::test]
async fn no_op_changes_write_nothing_more() {
    let (_dir, mut live) = new_live();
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

#[tokio::test]
async fn an_update_returning_err_without_a_change_sends_no_update() {
    let (_dir, mut live) = new_live();
    // A root with no turns has no log, so its changes reach no Feed: give it one.
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    let mut follower = Follower::attach(&live).await;
    let before = live.session().clone();
    let result: Result<(), &str> = live.change(|_| Err("nothing applied"));
    assert!(result.is_err());
    assert!(follower.catch_up().is_empty());
    assert!(before.same(live.session()));
}

#[tokio::test]
async fn an_update_returning_err_after_a_partial_change_still_publishes() {
    let (_dir, mut live) = new_live();
    let result: Result<(), &str> = live.change(|draft| {
        draft.set_model("openai/a/b".parse().unwrap());
        Err("failed after a step")
    });
    assert!(result.is_err());
    assert_eq!(live.session().settings().model.model(), "a/b");
    let mut later = Follower::attach(&live).await;
    assert_eq!(later.session().settings().model.model(), "a/b");
}

#[tokio::test]
async fn a_live_only_change_publishes() {
    let (_dir, mut live) = new_live();
    let before = live.session().clone();
    let id = Uuid::new_v4();
    live.change(|draft| draft.live_mut().set_tool_progress(id, progress()));
    assert!(!before.same(live.session()));
    let mut later = Follower::attach(&live).await;
    assert!(later.session().live().tool_progress().contains_key(&id));
}

#[tokio::test]
async fn live_state_is_never_written_to_the_log() {
    let (_dir, mut live) = new_live();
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

#[test]
fn start_child_creates_and_persists_the_child_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let live = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    assert_eq!(store.read_child(parent, child.id()).unwrap().session, child);
    assert_eq!(live.session(), &child);
}

#[tokio::test]
async fn begin_new_session_publishes_the_fresh_session() {
    let (_dir, mut live) = new_live();
    let mut old = Follower::attach(&live).await;
    let old_id = live.session().id();
    let fresh = live
        .begin_new_session(
            CallSettings::with_model("openai/custom/model".parse().unwrap()),
            false,
        )
        .await;
    // The followers of the Session left see their Feed end, and a Client that attaches again is
    // served the fresh Session.
    let ended = tokio::time::timeout(std::time::Duration::from_secs(2), old.attached.recv())
        .await
        .expect("the old Feed ends within 2s of begin_new_session");
    assert!(ended.unwrap().is_none());
    let mut next = Follower::attach(&live).await;
    let observed = next.session().clone();
    assert_ne!(observed.id(), old_id);
    assert_eq!(observed.id(), fresh.id());
    assert_eq!(observed, fresh);
}
