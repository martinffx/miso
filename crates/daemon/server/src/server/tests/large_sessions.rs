//! A root whose Subagents take it over the line limit: `attach` still answers, the Subagents are
//! listed, and each is asked for in its own message.

use super::*;
use crate::factory::ActiveProvider;
use miso_client::ListedState;
use miso_core::config::{ModelId, OPENROUTER_PROVIDER, ProviderId};
use miso_core::project::Project;
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session, UserMessage,
};
use miso_provider_http::{OpenRouterProvider, Paced, SecretValue};
use miso_session::{LiveSession, SessionStore};
use tokio::sync::oneshot;

/// The Session Store `f`'s roots write to.
pub(super) fn store(f: &Fixture) -> SessionStore {
    let launch = f.launch();
    let origin = miso_core::project::SessionOrigin::from_launch(&launch).unwrap();
    let project = Project::from_origin(&origin).unwrap();
    SessionStore::from_config_root(f.tmp.path().join("state"), project, origin)
}

/// A finished Subagent of `root` whose one User Turn holds `text`, settled Completed.
fn finished_child(root: &Session, text: &str) -> Session {
    finished_child_of(root, vec![text.to_owned()])
}

/// As `finished_child`, with one User Turn per text, so a Subagent's Session can be made to grow
/// over the line limit on its own.
fn finished_child_of(root: &Session, texts: Vec<String>) -> Session {
    let mut draft = SessionDraft::new(open_child(root));
    for text in texts {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    }
    draft
        .apply_decider(|s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .expect("the Assignment settles");
    draft.into_parts().0
}

/// A Subagent of `root` with no turns yet and its Assignment open.
pub(super) fn open_child(root: &Session) -> Session {
    let metadata = DelegationMetadata::new(
        root.id(),
        "spawn-1".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Inspection".into(),
    );
    Session::delegated(Default::default(), metadata)
}

/// A root Session with one answer, its log on disk, and its id.
async fn stored_root(f: &Fixture) -> Uuid {
    let (mut author, id) = f.open(OpenStart::New).await;
    author.submit(id, "hello").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "answer")).await;
    drop(probe);
    author.hang_up().await;
    eventually("the root closes", || f.roots().is_empty()).await;
    id
}

/// Seeds `count` finished Subagents of `id`, each holding a prompt of `chars` characters, so the
/// Subagents together are over the line limit while each one is under it.
fn seed_subagents(f: &Fixture, id: Uuid, count: usize, chars: usize) -> Vec<Uuid> {
    let store = store(f);
    let mut root = Session::default();
    root.set_id_for_test(id);
    let mut ids = Vec::new();
    for _ in 0..count {
        let child = finished_child(&root, &"x".repeat(chars));
        ids.push(child.id());
        miso_session::seed_log(&store, &child);
    }
    ids
}

/// The Subagent ids an attach Snapshot lists.
fn listed(snapshot: &miso_client::Snapshot) -> Vec<Uuid> {
    snapshot
        .subagents
        .iter()
        .map(|listed| listed.session_id)
        .collect()
}

/// A stored root, with a Delegated Result imported for each of `count` finished Subagents whose
/// logs hold `chars`-character prompts. Returns the root's id and the Subagent ids.
async fn stored_root_with_results(f: &Fixture, count: usize, chars: usize) -> (Uuid, Vec<Uuid>) {
    let store = store(f);
    let mut root = Session::default();
    let id = root.id();
    let mut ids = Vec::new();
    for _ in 0..count {
        let child = finished_child(&root, &"x".repeat(chars));
        ids.push(child.id());
        miso_session::seed_log(&store, &child);
        let read = store.read_child(id, child.id()).unwrap().session;
        let mut draft = SessionDraft::new(root.clone());
        draft.apply_certain_decider(|session| session.import_child_result(&read));
        root = draft.into_parts().0;
    }
    // The root's own log holds the imported results, so the list is built from them.
    miso_session::seed_log(&store, &root);
    (id, ids)
}

#[tokio::test(flavor = "multi_thread")]
async fn continue_opens_a_root_whose_subagents_together_exceed_the_line_limit() {
    let f = Fixture::new(instant("answer")).await;
    let id = stored_root(&f).await;
    let seeded = seed_subagents(&f, id, 4, 20_000);

    let (mut client, opened) = f.open_limited(OpenStart::Continue).await;
    assert_eq!(opened, id, "continue opens the stored root");
    let attached = client.attach_snapshot(id).await;

    assert_eq!(attached.session.id(), id);
    let names = listed(&attached);
    for child in &seeded {
        assert!(names.contains(child), "every Subagent is listed: {names:?}");
    }
    // No Subagent's Session is in the attach reply: each comes in its own message.
    for child in &seeded {
        let loaded = client.subagent_snapshot(id, *child).await;
        assert_eq!(loaded.session_id, *child);
        assert!(
            loaded.session.delegation().unwrap().is_settled(),
            "the Subagent's own log holds its outcome"
        );
    }

    // The Client then receives the root's live updates.
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    let reply = driver.submit(id, "still here").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let (from, _) = client.next_update().await;
    assert_eq!(from, id, "the root's updates keep coming");

    client.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_by_id_opens_the_root_lists_every_subagent_and_follows_its_updates() {
    let f = Fixture::new(instant("answer")).await;
    // A stored root that holds a Delegated Result for each Subagent, and their logs beside it: the
    // list comes from the root's own turns when the root no longer holds their copies.
    let (id, seeded) = stored_root_with_results(&f, 4, 20_000).await;

    let (mut client, resumed) = f.open_limited(OpenStart::Resume { id }).await;
    assert_eq!(resumed, id);
    let attached = client.attach_snapshot(id).await;
    let names = listed(&attached);
    for child in &seeded {
        assert!(names.contains(child), "every Subagent is listed: {names:?}");
    }
    for child in &seeded {
        let loaded = client.subagent_snapshot(id, *child).await;
        assert_eq!(loaded.session_id, *child);
    }

    // The Client then receives the root's live updates.
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    let reply = driver.submit(id, "still here").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let mut updates = 0;
    while updates == 0 {
        let (from, _) = client.next_update().await;
        if from == id {
            updates += 1;
        }
    }
    assert!(updates > 0, "the root's updates keep coming");

    client.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lagged_recovery_over_the_limit_attaches_again_once_and_loses_no_update() {
    let f = Fixture::new(Script::Flood).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    let reply = driver.submit(id, "flood").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "x")).await;
    drop(probe);
    driver.hang_up().await;
    eventually("the root closes", || f.roots().is_empty()).await;
    // Its Subagents, together over the limit but each under it.
    let seeded = seed_subagents(&f, id, 4, 20_000);

    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    // A pipe too small to hold an update, and a Client that does not read, hold the Server's
    // writer up while a turn streams past the feed's buffer.
    let server = Server::with_max_line(f.registry.clone(), LIMIT, test_build_id());
    let mut follower = f.connect_to(server, 256);
    follower.hello().await;
    assert_eq!(follower.open(OpenStart::Resume { id }).await, id);
    let first = follower.attach_snapshot(id).await;
    assert_eq!(
        listed(&first).len(),
        seeded.len(),
        "every seeded Subagent is listed"
    );

    let probe = f.probe(id).await;
    driver.submit(id, "flood again").await;
    until_session(&probe, |session| session.turns().len() >= 4).await;
    drop(probe);

    // The follower fell behind: it is told once, and attaches again.
    let mut lagged = 0;
    loop {
        let (from, update) = follower.next_update().await;
        assert_eq!(from, id);
        if matches!(update, Update::Lagged) {
            lagged += 1;
            break;
        }
    }
    assert_eq!(lagged, 1);
    follower.assert_silent(Duration::from_millis(200)).await;
    let again = follower.attach_snapshot(id).await;
    // One re-attach answered, with every Subagent listed and the whole root (no lost update).
    assert_eq!(listed(&again).len(), listed(&first).len());
    let reply_text = again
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
async fn a_subagents_reply_over_the_limit_fails_that_request_and_the_root_goes_on() {
    let f = Fixture::new(instant("answer")).await;
    let id = stored_root(&f).await;
    // One Subagent whose log alone is over the limit, beside ones that fit.
    let store = store(&f);
    let mut root = Session::default();
    root.set_id_for_test(id);
    let big = "z".repeat(30_000);
    let oversized = finished_child_of(&root, vec![big.clone(), big.clone(), big]);
    let fit = finished_child(&root, &"x".repeat(1_000));
    miso_session::seed_log(&store, &oversized);
    miso_session::seed_log(&store, &fit);

    let (mut client, opened) = f.open_limited(OpenStart::Resume { id }).await;
    assert_eq!(opened, id);
    let attached = client.attach_snapshot(id).await;
    assert!(listed(&attached).contains(&oversized.id()));

    let ask = client.subagent(id, oversized.id()).await;
    assert!(
        matches!(
            ask,
            Err(RpcError::Server(ServerError::Io { ref message }))
                if message.contains("line limit")
        ),
        "{ask:?}"
    );
    // The root's follow is still on, and the Subagent that fits still answers.
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    let reply = driver.submit(id, "still here").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let (from, _) = client.next_update().await;
    assert_eq!(from, id, "the root's updates keep coming");
    let loaded = client.subagent_snapshot(id, fit.id()).await;
    assert_eq!(loaded.session_id, fit.id());

    client.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_subagent_with_no_feed_yet_answers_from_its_log_then_joins_it() {
    let f = Fixture::new(instant("answer")).await;
    let (mut author, id) = f.open(OpenStart::New).await;
    author.submit(id, "hello").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "answer")).await;
    drop(probe);
    author.hang_up().await;
    eventually("the root closes", || f.roots().is_empty()).await;

    // The Subagent's provider is held, so its log is on disk and it has no feed yet.
    let openrouter = ProviderId::new(OPENROUTER_PROVIDER).unwrap();
    let (occupied, holding) = oneshot::channel();
    let (release, released) = oneshot::channel::<()>();
    let (pool, url) = (f.providers.clone(), f.model.uri());
    let held = tokio::spawn({
        let openrouter = openrouter.clone();
        async move {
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
        }
    });
    holding.await.unwrap();
    let settings = CallSettings {
        model: ModelId::from_legacy(openrouter.clone(), "z-ai/glm-5.3-flash"),
        ..CallSettings::on_openai()
    };
    let metadata = DelegationMetadata::new(
        id,
        "spawn-open".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Running".into(),
    )
    .with_call_settings(&settings);
    let mut child = SessionDraft::new(Session::delegated(settings, metadata));
    child.apply_certain_decider(|s| s.record_mode("code"));
    let child = child.into_parts().0;
    let child_id = child.id();
    drop(LiveSession::start_child(store(&f), child).unwrap());

    let (mut client, _) = f.open(OpenStart::Resume { id }).await;
    let attached = client.attach_snapshot(id).await;
    let entry = attached
        .subagents
        .iter()
        .find(|listed| listed.session_id == child_id)
        .expect("the running Subagent is listed");
    assert!(
        matches!(entry.state, ListedState::Running { .. }),
        "{:?}",
        entry.state
    );
    // Requested before the provider is released: the answer comes from its log.
    let loaded = client.subagent_snapshot(id, child_id).await;
    assert_eq!(loaded.session_id, child_id);
    assert!(
        !loaded.session.delegation().unwrap().is_settled(),
        "its Assignment is open"
    );
    release.send(()).unwrap();

    // The Subagent's own lines reach the Client that asked for it once it runs.
    let mut lines = 0;
    while lines == 0 {
        let (from, update) = client.next_update().await;
        if from == child_id
            && let Update::Committed { lines: more } = &update
        {
            lines += more.len();
        }
    }
    assert!(lines > 0, "the Subagent's lines reach the Client");
    held.await.unwrap().unwrap();
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_unreadable_log_leaves_the_root_open_and_the_subagent_listed_as_ended() {
    let f = Fixture::new(Script::SpawnChild(Gate::opened())).await;
    let (mut first, id) = f.open(OpenStart::New).await;
    first.submit(id, "delegate").await;
    let probe = f.probe(id).await;
    let session = until_session(&probe, |session| {
        session
            .live()
            .children()
            .iter()
            .any(|(_, child)| child.delegation().is_some_and(|d| d.is_settled()))
    })
    .await;
    let child = session.live().children()[0].0;
    eventually("the Subagent's feed is gone", || {
        probe.feed().children().get(child).is_none()
    })
    .await;
    std::fs::remove_file(probe.store().child_log_path(id, child)).unwrap();
    first.hang_up().await;

    let (mut second, same) = f.open_limited(OpenStart::Resume { id }).await;
    assert_eq!(same, id);
    let attached = second.attach_snapshot(same).await;
    let entry = attached
        .subagents
        .iter()
        .find(|listed| listed.session_id == child)
        .expect("the Subagent is listed even with no readable log");
    assert!(
        matches!(entry.state, ListedState::Ended { .. }),
        "{:?}",
        entry.state
    );
    let ask = second.subagent(same, child).await;
    assert!(
        matches!(ask, Err(RpcError::Server(ServerError::NotFound { .. }))),
        "{ask:?}"
    );
    // The root stays usable after the refused load.
    let reply = second.submit(same, "still here").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    drop(probe);
    second.leave().await;
    f.settle().await;
}
