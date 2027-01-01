//! `attach` and the updates that follow it, through the Server over a duplex pipe.

use super::*;
use crate::factory::ActiveProvider;
use crate::sessions::Attached;
use miso_client::{AttachParams, ListedState};
use miso_core::config::{ModelId, OPENROUTER_PROVIDER, ProviderId};
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, LiveChange,
    Session,
};
use miso_provider_http::{OpenRouterProvider, Paced, SecretValue};
use miso_session::LiveSession;
use tokio::sync::oneshot;

/// What a Client does with an update: folds it into its copy of the Session. A delta it cannot
/// apply is skipped, as the protocol says.
fn fold(session: Session, update: &Update) -> Session {
    match update {
        Update::Committed { lines } => lines.iter().fold(session, |session, line| {
            session.update(&line.event).unwrap()
        }),
        Update::Delta { delta, .. } => session.stream(delta).unwrap_or(session),
        Update::Live { change, .. } => session.apply_live(change),
        Update::Closed | Update::Lagged => session,
    }
}

fn settled(session: &Session) -> bool {
    session.delegation().is_some_and(|run| run.is_settled())
}

impl Client {
    async fn attach(&mut self, session_id: Uuid) -> Response {
        self.call(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id,
        }))
        .await
    }
}

fn spawned_child(session: &Session) -> Option<Uuid> {
    session.live().children().iter().map(|(id, _)| *id).next()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_sees_a_turn_to_finalized() {
    let f = Fixture::new(instant("hi there")).await;
    let (mut follower, id) = f.open(OpenStart::New).await;
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    let mut session = follower.attach_snapshot(id).await.session;

    driver.submit(id, "hello").await;
    while !answered(&session, "hi there") {
        let (from, update) = follower.next_update().await;
        assert_eq!(from, id);
        session = fold(session, &update);
    }

    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_carries_the_roots_live_state_as_live_changes() {
    let f = Fixture::new(instant("hi")).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| !session.live().mode().is_empty()).await;

    let snapshot = client.attach_snapshot(id).await;

    assert!(
        snapshot
            .live
            .iter()
            .any(|change| matches!(change, LiveChange::Mode(_))),
        "{:?}",
        snapshot.live
    );
    assert!(
        snapshot
            .live
            .iter()
            .any(|change| matches!(change, LiveChange::Config(_))),
        "{:?}",
        snapshot.live
    );
    assert!(snapshot.subagents.is_empty());
    drop(probe);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_after_a_child_finished_still_lists_it() {
    let f = Fixture::new(Script::SpawnChild(Gate::opened())).await;
    let (mut first, id) = f.open(OpenStart::New).await;
    first.submit(id, "delegate").await;
    let probe = f.probe(id).await;
    let session = until_session(&probe, |session| {
        session
            .live()
            .children()
            .iter()
            .any(|(_, child)| settled(child))
    })
    .await;
    let child = spawned_child(&session).unwrap();
    eventually("the child's feed is gone", || {
        probe.feed().children().get(child).is_none()
    })
    .await;
    first.hang_up().await;

    let (mut second, same) = f.open(OpenStart::Resume { id }).await;
    let snapshot = second.attach_snapshot(same).await;

    assert_eq!(snapshot.subagents.len(), 1);
    let listed = &snapshot.subagents[0];
    assert_eq!(listed.session_id, child);
    assert!(
        matches!(listed.state, ListedState::Ended { .. }),
        "{:?}",
        listed.state
    );
    let loaded = second.subagent_snapshot(same, child).await;
    assert!(loaded.seq > 0, "read from its log");
    assert!(settled(&loaded.session), "the log holds the outcome");
    drop(probe);
    second.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_started_while_following_is_followed_to_its_end_without_closed() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::SpawnChild(gate.clone())).await;
    let (mut follower, id) = f.open(OpenStart::New).await;
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    follower.attach_snapshot(id).await;
    driver.submit(id, "delegate").await;

    let mut seen = Vec::new();
    let mut child_lines = Vec::new();
    let (child, ended_at) = loop {
        let (from, update) = follower.next_update().await;
        assert!(
            !matches!(update, Update::Closed | Update::Lagged),
            "{update:?}"
        );
        if from != id {
            if let Update::Committed { lines } = &update {
                child_lines.extend(lines.clone());
            }
            seen.push((from, "child"));
            continue;
        }
        match &update {
            Update::Live {
                change: LiveChange::ChildStarted { session_id, .. },
                ..
            } => {
                seen.push((*session_id, "started"));
                // The child runs until now, so the follower joins it while it runs.
                gate.open();
            }
            Update::Live {
                change: LiveChange::ChildEnded { session_id, .. },
                ..
            } => break (*session_id, seen.len()),
            _ => {}
        }
    };

    assert_eq!(seen.first(), Some(&(child, "started")), "{seen:?}");
    assert!(ended_at > 1, "the child's lines come between: {seen:?}");
    let rebuilt = child_lines
        .iter()
        .fold(Session::default(), |session, line| {
            session.fold(&line.event).unwrap()
        });
    assert!(settled(&rebuilt), "its last lines came before ChildEnded");
    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_child_in_a_snapshot_is_followed_to_its_end() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::SpawnChild(gate.clone())).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    driver.submit(id, "delegate").await;
    let probe = f.probe(id).await;
    let session = until_session(&probe, |session| {
        session
            .live()
            .children()
            .iter()
            .any(|(child, _)| probe.feed().children().get(*child).is_some())
    })
    .await;
    let child = spawned_child(&session).unwrap();

    let (mut follower, _) = f.open(OpenStart::Resume { id }).await;
    let snapshot = follower.attach_snapshot(id).await;
    // The list names it as running; its Session comes when it is asked for.
    let listed = snapshot
        .subagents
        .iter()
        .find(|listed| listed.session_id == child)
        .expect("the running child is listed");
    assert!(
        matches!(listed.state, ListedState::Running { .. }),
        "{:?}",
        listed.state
    );
    let mut listed = follower.subagent_snapshot(id, child).await.session;
    gate.open();

    while !settled(&listed) {
        let (from, update) = follower.next_update().await;
        assert!(
            !matches!(update, Update::Closed | Update::Lagged),
            "{update:?}"
        );
        if from == child {
            listed = fold(listed, &update);
        }
    }
    drop(probe);
    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lagged_follower_gets_lagged_and_attaches_again() {
    let f = Fixture::new(Script::Flood).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    // A pipe too small to hold an update, and a follower that does not read, hold the Server's
    // writer up while the turn streams thousands of chunks past the feed's buffer.
    let mut follower = f.connect_with(256);
    follower.hello().await;
    follower.open(OpenStart::Resume { id }).await;
    follower.attach_snapshot(id).await;

    driver.submit(id, "flood").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "x")).await;
    drop(probe);

    let lagged = loop {
        let (from, update) = follower.next_update().await;
        if matches!(update, Update::Lagged) {
            break from;
        }
    };
    assert_eq!(lagged, id);
    follower.assert_silent(Duration::from_millis(200)).await;
    // The ended follow takes no new one.
    let refused = follower.subagent(id, Uuid::new_v4()).await;
    assert!(
        matches!(refused, Err(RpcError::Server(ServerError::NotLive))),
        "{refused:?}"
    );
    let snapshot = follower.attach_snapshot(id).await;
    let reply_text = snapshot
        .session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .map(|turn| turn.response_text().len())
        .max();
    assert_eq!(reply_text, Some(3000), "the snapshot is whole");
    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attaching_during_a_running_tool_shows_its_progress_before_any_update() {
    let f = Fixture::new(Script::HeldShell).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    driver.submit(id, "run it").await;
    let probe = f.probe(id).await;
    let parked = until_session(&probe, |session| !session.awaiting_approvals().is_empty()).await;
    let tool_item_id = parked.awaiting_approvals()[0].id();
    let approved = driver
        .request(
            id,
            Action::ToolApproval {
                tool_item_id,
                decision: Decision::Approve { note: None },
            },
        )
        .await;
    assert!(matches!(approved, Reply::Accepted { .. }), "{approved:?}");
    until_session(&probe, |session| !session.live().tool_progress().is_empty()).await;

    let (mut follower, _) = f.open(OpenStart::Resume { id }).await;
    let snapshot = follower.attach_snapshot(id).await;

    let (from, update) = follower.next_update().await;
    assert_eq!(from, id);
    let Update::Delta {
        after_seq,
        delta: miso_core::types::event::LiveDelta::ToolProgress { item_id, progress },
    } = update
    else {
        panic!("expected the tool's progress first, got {update:?}");
    };
    assert_eq!(after_seq, snapshot.seq);
    assert_eq!(item_id, tool_item_id);
    assert!(
        progress.started_at.is_some(),
        "the start time crosses the wire"
    );
    // Let the command end, so the root can stop.
    std::fs::write(f.launch().join("release"), "").unwrap();
    until_session(&probe, |session| answered(session, "done")).await;
    drop(probe);
    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attaching_again_gets_a_snapshot_with_the_live_state_missed_meanwhile() {
    let f = Fixture::new(instant("hi there")).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| !session.live().mode().is_empty()).await;
    let first = client.attach_snapshot(id).await;
    assert!(
        first
            .live
            .iter()
            .any(|change| matches!(change, LiveChange::Mode(mode) if mode != "plan")),
        "{:?}",
        first.live
    );
    // Live Changes are never logged: the gap adds no line, so lines alone would show nothing.
    let reply = client.request(id, Action::SetMode("plan".into())).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    until_session(&probe, |session| session.live().mode() == "plan").await;

    let again = client.attach(id).await;

    let Ok(ServerResult::Snapshot(snapshot)) = again else {
        panic!("expected a snapshot, got {again:?}");
    };
    assert_eq!(snapshot.seq, first.seq, "the gap committed nothing");
    assert!(
        snapshot
            .live
            .iter()
            .any(|change| matches!(change, LiveChange::Mode(mode) if mode == "plan")),
        "{:?}",
        snapshot.live
    );
    drop(probe);
    client.leave().await;
    f.settle().await;
}

/// Saves, for the idle root of `probe`, a Subagent on an open Assignment that no loop works on.
pub(super) fn seed_open_child(probe: &Attached, model: ModelId) -> Uuid {
    let root = probe.session_id();
    let settings = CallSettings {
        model,
        ..CallSettings::on_openai()
    };
    let metadata = DelegationMetadata::new(
        root,
        "spawn-1".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Inspection".into(),
    )
    .with_call_settings(&settings);
    let mut child = SessionDraft::new(Session::delegated(settings, metadata));
    child.apply_certain_decider(|s| s.record_mode("code"));
    let child = child.into_parts().0;
    let id = child.id();
    drop(LiveSession::start_child(probe.store(), child).unwrap());
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_attached_while_a_continued_subagent_is_starting_follows_it() {
    let f = Fixture::new(instant("hi")).await;
    let (mut first, id) = f.open(OpenStart::New).await;
    first.submit(id, "hello").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "hi")).await;
    let openrouter = ProviderId::new(OPENROUTER_PROVIDER).unwrap();
    let child = seed_open_child(
        &probe,
        ModelId::from_legacy(openrouter.clone(), "z-ai/glm-5.3-flash"),
    );
    drop(probe);
    first.hang_up().await;
    eventually("the root closes", || f.roots().is_empty()).await;

    // The Subagent's provider is held until the Client has attached.
    let (occupied, holding) = oneshot::channel();
    let (release, released) = oneshot::channel::<()>();
    let (pool, url) = (f.providers.clone(), f.model.uri());
    let held = tokio::spawn(async move {
        pool.get_with(&openrouter, || async move {
            occupied.send(()).unwrap();
            released.await.unwrap();
            Ok(ActiveProvider::OpenRouter(Paced::new(
                OpenRouterProvider::with_url_override(
                    SecretValue::from("sk-or"),
                    format!("{url}/responses"),
                )
                .unwrap(),
            )))
        })
        .await
    });
    holding.await.unwrap();
    let (mut client, _) = f.open(OpenStart::Resume { id }).await;
    client.attach_snapshot(id).await;
    release.send(()).unwrap();

    let mut lines = 0;
    loop {
        match client.next_update().await {
            (from, Update::Committed { lines: more }) if from == child => lines += more.len(),
            (
                _,
                Update::Live {
                    change: LiveChange::ChildEnded { session_id, .. },
                    ..
                },
            ) if session_id == child => break,
            _ => {}
        }
    }

    assert!(lines > 0, "the Subagent's lines come before its end");
    held.await.unwrap().unwrap();
    client.leave().await;
    f.settle().await;
}

/// A finished child whose Session Log `spoil` makes unreadable does not stop `attach`: the root is
/// snapshotted, the child is listed as ended, its own request fails, and the root stays usable.
async fn attach_skips_a_finished_child_whose_log_is_unreadable(spoil: impl Fn(&std::path::Path)) {
    let f = Fixture::new(Script::SpawnChild(Gate::opened())).await;
    let (mut first, id) = f.open(OpenStart::New).await;
    first.submit(id, "delegate").await;
    let probe = f.probe(id).await;
    let session = until_session(&probe, |session| {
        session
            .live()
            .children()
            .iter()
            .any(|(_, child)| settled(child))
    })
    .await;
    let child = spawned_child(&session).unwrap();
    // The coordinator removes a child's feed only after the child's task ended, and that task
    // closes (drops) its Live Session first, so the log is released before it is spoiled.
    eventually("the child's feed is gone", || {
        probe.feed().children().get(child).is_none()
    })
    .await;
    spoil(&probe.store().child_log_path(id, child));
    first.hang_up().await;

    let (mut second, same) = f.open(OpenStart::Resume { id }).await;
    let snapshot = second.attach_snapshot(same).await;

    assert_eq!(snapshot.session.id(), id, "the root opens");
    let listed = snapshot
        .subagents
        .iter()
        .find(|listed| listed.session_id == child)
        .expect("the child is listed");
    assert!(
        matches!(listed.state, ListedState::Ended { .. }),
        "{:?}",
        listed.state
    );
    let ask = second.subagent(same, child).await;
    assert!(
        matches!(
            ask,
            Err(RpcError::Server(
                ServerError::NotFound { .. } | ServerError::Corrupt { .. }
            ))
        ),
        "{ask:?}"
    );
    // The root stays usable: another attach answers, and the root follows its updates.
    let again = second.attach_snapshot(same).await;
    assert_eq!(again.session.id(), id);
    let reply = second.submit(same, "still here").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    drop(probe);
    second.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_skips_a_finished_child_whose_log_was_removed() {
    attach_skips_a_finished_child_whose_log_is_unreadable(|path| {
        std::fs::remove_file(path).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_skips_a_finished_child_whose_log_is_corrupt() {
    attach_skips_a_finished_child_whose_log_is_unreadable(|path| {
        std::fs::write(path, "not a log line\n{\"seq\": 1}\n").unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_needs_hello_and_the_open_root() {
    let f = Fixture::new(instant("hi")).await;
    let mut client = f.connect();
    let before_hello = client.attach(Uuid::new_v4()).await;
    client.hello().await;
    let before_open = client.attach(Uuid::new_v4()).await;
    let id = client.open(OpenStart::New).await;

    let other = client.attach(Uuid::new_v4()).await;
    let own = client.attach(id).await;

    assert!(matches!(before_hello, Err(RpcError::InvalidRequest(_))));
    assert!(matches!(
        before_open,
        Err(RpcError::Server(ServerError::NotLive))
    ));
    assert!(matches!(other, Err(RpcError::Server(ServerError::NotLive))));
    assert!(matches!(own, Ok(ServerResult::Snapshot(_))));
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subagent_needs_hello_and_the_attached_root() {
    let f = Fixture::new(instant("hi")).await;
    let mut client = f.connect();
    let child = Uuid::new_v4();
    let before_hello = client.subagent(Uuid::new_v4(), child).await;
    client.hello().await;
    let id = client.open(OpenStart::New).await;
    let before_attach = client.subagent(id, child).await;
    client.attach_snapshot(id).await;

    let other = client.subagent(Uuid::new_v4(), child).await;

    assert!(matches!(before_hello, Err(RpcError::InvalidRequest(_))));
    for refused in [before_attach, other] {
        assert!(
            matches!(refused, Err(RpcError::Server(ServerError::NotLive))),
            "{refused:?}"
        );
    }
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_stops_forwarding_the_old_root_to_the_caller() {
    let f = Fixture::new(Script::Text {
        text: "old turn done",
        delay: Duration::from_millis(500),
    })
    .await;
    let (mut caller, old) = f.open(OpenStart::New).await;
    caller.attach_snapshot(old).await;
    // A second seat, taken before the /clear: the caller's leaving does not stop the old
    // root, so it keeps running its turn while the caller is no longer following it.
    let probe = f.probe(old).await;
    caller.submit(old, "work").await;

    let reply = caller.submit(old, "/clear").await;

    assert!(matches!(outcome(&reply), Some(Outcome::NewSession { .. })));
    // What the old root sent before the reply is already read; its turn finishes unheard.
    caller.updates.clear();
    until_session(&probe, |session| answered(session, "old turn done")).await;
    caller.assert_silent(Duration::from_millis(200)).await;
    drop(probe);
    caller.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_open_ends_the_follow_of_the_old_root() {
    let f = Fixture::new(instant("old turn done")).await;
    let (mut client, old) = f.open(OpenStart::New).await;
    let (mut driver, _) = f.open(OpenStart::Resume { id: old }).await;
    let probe = f.probe(old).await;
    // The loop publishes its mode once it starts; let that go by before following.
    until_session(&probe, |session| !session.live().mode().is_empty()).await;
    client.attach_snapshot(old).await;

    let new = client.open(OpenStart::New).await;
    assert_ne!(new, old);
    client.updates.clear();
    driver.submit(old, "work").await;
    until_session(&probe, |session| answered(session, "old turn done")).await;

    client.assert_silent(Duration::from_millis(200)).await;
    drop(probe);
    client.hang_up().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_that_stops_while_followed_sends_closed() {
    let f = Fixture::new(instant("hi")).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    client.attach_snapshot(id).await;
    let probe = f.probe(id).await;

    // Both seats are held, so only the stop ends the root.
    probe.send(miso_agent::Command::Shutdown).unwrap();

    // Whatever the root sent before it stopped, the stream ends with `Closed`.
    loop {
        let (from, update) = client.next_update().await;
        assert_eq!(from, id);
        if matches!(update, Update::Closed) {
            break;
        }
    }
    // The root's loop has ended, so the Client's root is not live.
    let after = client
        .call(ClientCall::Request(RequestParams {
            session_id: id,
            action: submission("hello"),
        }))
        .await;
    assert!(
        matches!(after, Err(RpcError::Server(ServerError::NotLive))),
        "{after:?}"
    );
    drop(probe);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_set_on_an_empty_root_reaches_an_attached_client() {
    let f = Fixture::new(instant("hi there")).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    client.attach_snapshot(id).await;
    let picked: miso_core::config::ModelId = "openai/gpt-picked".parse().unwrap();

    let reply = client.request(id, Action::SetModel(picked.clone())).await;

    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    // The root has no turns and no log, so no line is written: the Client is told to attach
    // again, and the Snapshot it then gets holds the model.
    loop {
        let (_, update) = client.next_update().await;
        if matches!(update, Update::Closed) {
            break;
        }
    }
    let session = client.attach_snapshot(id).await.session;
    assert_eq!(
        miso_core::session_log::stored_model(&session),
        Some(&picked)
    );
    client.hang_up().await;
    f.settle().await;
}

async fn wait_closed(client: &mut Client, expected_id: Uuid) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (from, update) = client.next_update().await;
            assert_eq!(from, expected_id);
            if matches!(update, Update::Closed) {
                break;
            }
        }
    })
    .await
    .expect("follower received Update::Closed to reattach");
}

#[tokio::test(flavor = "multi_thread")]
async fn turnless_root_toggles_auto_approval_live_for_attached_followers() {
    let f = Fixture::with_auto_approval(instant("hi"), Some("openai/gpt-5.5"), false, true).await;
    let (mut follower, id) = f.open(OpenStart::New).await;
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    let initial = follower.attach_snapshot(id).await.session;
    assert!(!initial.auto_approval());

    let enable = driver.request(id, Action::SetAutoApproval(true)).await;
    assert!(matches!(enable, Reply::Accepted { .. }), "{enable:?}");
    wait_closed(&mut follower, id).await;
    let enabled = follower.attach_snapshot(id).await.session;
    assert!(enabled.auto_approval());

    let disable = driver.request(id, Action::SetAutoApproval(false)).await;
    assert!(matches!(disable, Reply::Accepted { .. }), "{disable:?}");
    wait_closed(&mut follower, id).await;
    let disabled = follower.attach_snapshot(id).await.session;
    assert!(!disabled.auto_approval());

    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turnless_clear_with_saved_auto_approval_and_clearing_decision_model_updates_followers() {
    let f = Fixture::with_auto_approval(instant("hi"), Some("openai/gpt-5.5"), true, true).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let initial = client.attach_snapshot(id).await.session;
    assert!(initial.auto_approval());

    let reply = client.submit(id, "/clear").await;
    let Some(Outcome::NewSession {
        session_id: Some(fresh),
    }) = outcome(&reply)
    else {
        panic!("expected a new Session, got {reply:?}");
    };
    let fresh = *fresh;
    client.updates.clear();
    let fresh_session = client.attach_snapshot(fresh).await.session;
    assert!(fresh_session.auto_approval());

    let saved = client
        .request(
            fresh,
            Action::SetSetting(miso_core::config::Setting::DecisionModel(None)),
        )
        .await;
    assert!(matches!(saved, Reply::Accepted { .. }), "{saved:?}");

    wait_closed(&mut client, fresh).await;
    let snapshot = client.attach_snapshot(fresh).await;
    let session = snapshot
        .live
        .iter()
        .fold(snapshot.session, |session, change| {
            session.apply_live(change)
        });
    assert!(!session.auto_approval());
    assert!(
        session
            .live()
            .config()
            .is_some_and(|c| c.saved.decision_model.is_none())
    );

    client.leave().await;
    f.settle().await;
}

/// `/clear` on `old`, and the fresh root's Session once its loop has started.
async fn cleared(f: &Fixture, client: &mut Client, old: Uuid) -> (Uuid, Session) {
    let reply = client.submit(old, "/clear").await;
    let Some(Outcome::NewSession {
        session_id: Some(fresh),
    }) = outcome(&reply)
    else {
        panic!("expected a new Session, got {reply:?}");
    };
    let fresh = *fresh;
    let probe = f.probe(fresh).await;
    let session = until_session(&probe, |session| !session.live().mode().is_empty()).await;
    (fresh, session)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_after_the_trust_answer_gives_the_fresh_root_git() {
    use miso_core::config::SandboxMode;
    if matches!(
        miso_tools::availability(),
        miso_tools::Availability::Unavailable(_)
    ) {
        return;
    }
    let f = Fixture::with_sandbox(instant("answer"), SandboxMode::On, "plant", None).await;
    let (root, _) = planted_repo(&f);
    let mut client = f.connect();
    client.launch = root.clone();
    client.hello().await;
    let old = client.open(OpenStart::New).await;
    client.attach_snapshot(old).await;
    let before = git_snapshot(&mut client, old).await;
    assert!(
        matches!(before, Ok(ServerResult::Git(Some(GitSnapshot::NoBranch)))),
        "{before:?}"
    );
    save_trust(&mut client, old, &root).await;

    let (fresh, _) = cleared(&f, &mut client, old).await;

    let git = git_snapshot(&mut client, fresh).await;
    assert!(
        matches!(&git, Ok(ServerResult::Git(Some(snapshot)))
            if *snapshot == GitSnapshot::branch("trunk", None)),
        "{git:?}"
    );
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_after_the_sandbox_mode_is_saved_attaches_with_the_fresh_roots_status() {
    use miso_client::SandboxStatus;
    use miso_core::config::{SandboxMode, Setting};
    let f = Fixture::new(instant("hi")).await;
    let (mut client, old) = f.open(OpenStart::New).await;
    let save = Action::SetSetting(Setting::SandboxMode(SandboxMode::On));
    let reply = client.request(old, save).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    let probe = f.probe(old).await;
    until_session(&probe, |session| {
        session
            .live()
            .config()
            .is_some_and(|config| config.saved.sandbox_mode == SandboxMode::On)
    })
    .await;
    drop(probe);
    let before = client.attach_snapshot(old).await;

    let (fresh, _) = cleared(&f, &mut client, old).await;
    let after = client.attach_snapshot(fresh).await;

    // The old root keeps the Sandbox it started with; the fresh one runs the saved mode.
    assert_eq!(before.sandbox, Some(SandboxStatus::Off));
    assert!(
        !matches!(after.sandbox, None | Some(SandboxStatus::Off)),
        "{:?}",
        after.sandbox
    );
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_keeps_the_saved_model_and_mode() {
    use miso_core::config::Setting;
    let f = Fixture::new(instant("hi")).await;
    let (mut client, old) = f.open(OpenStart::New).await;
    let picked: miso_core::config::ModelId = "openai/gpt-picked".parse().unwrap();
    for setting in [Setting::Model(picked.clone()), Setting::Mode("plan".into())] {
        let reply = client.request(old, Action::SetSetting(setting)).await;
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    }
    let probe = f.probe(old).await;
    until_session(&probe, |session| {
        session
            .live()
            .config()
            .is_some_and(|config| config.saved.model == picked && config.saved.mode == "plan")
    })
    .await;
    drop(probe);

    let (_, fresh) = cleared(&f, &mut client, old).await;

    assert_eq!(fresh.settings().model, picked);
    assert_eq!(fresh.live().mode(), "plan");
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_starts_with_yolo_off_and_no_session_rules() {
    use miso_core::shell_permissions::PermissionRule;
    let f = Fixture::new(instant("hi")).await;
    let (mut client, old) = f.open(OpenStart::New).await;
    let rule = PermissionRule::try_from("touch *".to_owned()).unwrap();
    for action in [
        Action::SetYolo(true),
        Action::AddSessionShellRules(vec![rule]),
    ] {
        let reply = client.request(old, action).await;
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    }
    let probe = f.probe(old).await;
    until_session(&probe, |session| {
        session.yolo() && !session.shell_rules().is_empty()
    })
    .await;

    let (_, fresh) = cleared(&f, &mut client, old).await;

    assert!(!fresh.yolo());
    assert!(fresh.shell_rules().is_empty());
    drop(probe);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_with_saved_auto_approval_and_no_credentials_starts_it_off_and_says_why() {
    let model = "openrouter/moonshotai/kimi-k2.5";
    let f = Fixture::with_auto_approval(instant("hi"), Some(model), true, false).await;
    let (mut client, old) = f.open(OpenStart::New).await;

    let (_, fresh) = cleared(&f, &mut client, old).await;

    assert!(!fresh.auto_approval());
    let error = fresh.live().error().expect("the reason is published");
    assert!(
        error.to_string().contains("auto_approval disabled"),
        "{error}"
    );
    client.leave().await;
    f.settle().await;
}
