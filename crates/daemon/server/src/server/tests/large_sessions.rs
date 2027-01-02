//! A root whose Subagents take it over the line limit: `attach` still answers, the Subagents are
//! listed, and each is asked for in its own message.

use super::*;
use crate::factory::ActiveProvider;
use miso_client::{ListedState, ReplyTurn, TurnRange, TurnsParams, TurnsReply};
use miso_core::config::{ModelId, OPENROUTER_PROVIDER, ProviderId};
use miso_core::project::Project;
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session, UserMessage,
};
use miso_provider_http::{OpenRouterProvider, Paced, SecretValue};
use miso_session::{LiveSession, SessionStore};
use serde_json::json;
use std::num::NonZeroUsize;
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
pub(super) async fn stored_root_with_results(
    f: &Fixture,
    count: usize,
    chars: usize,
) -> (Uuid, Vec<Uuid>) {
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
        let loaded = client.load_session(*child).await;
        assert_eq!(loaded.session.id(), *child);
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
        let loaded = client.load_session(*child).await;
        assert_eq!(loaded.session.id(), *child);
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
    // To the end of the turn, so that the follower cannot fall behind again once it attaches.
    until_session(&probe, |session| {
        session.turns().len() >= 4
            && session.turns().back().is_some_and(|turn| {
                turn.as_assistant()
                    .is_some_and(|turn| turn.status() == miso_core::types::TurnStatus::Finalized)
            })
    })
    .await;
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
    let whole = follower.load_session(id).await;
    let reply_text = whole
        .session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .map(|turn| turn.response_text().len())
        .max();
    assert_eq!(reply_text, Some(3000), "the Session is whole");

    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_over_the_limit_loads_in_parts_and_the_root_goes_on() {
    let f = Fixture::new(instant("answer")).await;
    let id = stored_root(&f).await;
    // One Subagent whose log alone is over the limit, beside one that fits.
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

    let loaded = client.load_session(oversized.id()).await;
    assert_eq!(loaded.session.turns().len(), oversized.turns().len());
    // The root's follow is still on, and the Subagent that fits still answers.
    let (mut driver, _) = f.open(OpenStart::Resume { id }).await;
    let reply = driver.submit(id, "still here").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let (from, _) = client.next_update().await;
    assert_eq!(from, id, "the root's updates keep coming");
    let loaded = client.load_session(fit.id()).await;
    assert_eq!(loaded.session.id(), fit.id());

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
    let loaded = client.load_session(child_id).await;
    assert_eq!(loaded.session.id(), child_id);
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
    let session = until_session(&probe, |session| !delivered(session).is_empty()).await;
    let child = delivered(&session)[0];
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
    let ask = second.subagent(child).await;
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

/// A finished Subagent of a stored root, holding a turn for each of `texts`, and a Client that
/// has opened the root, over a Server with the small line limit when `limited`.
async fn stored_turns(f: &Fixture, texts: Vec<String>, limited: bool) -> (Client, Uuid, Session) {
    let id = stored_root(f).await;
    let mut root = Session::default();
    root.set_id_for_test(id);
    let child = finished_child_of(&root, texts);
    miso_session::seed_log(&store(f), &child);
    let start = OpenStart::Resume { id };
    let (client, _) = if limited {
        f.open_limited(start).await
    } else {
        f.open(start).await
    };
    (client, id, child)
}

fn n(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

/// Which of `session`'s turns `reply` holds, by place.
fn places(reply: &TurnsReply, session: &Session) -> Vec<usize> {
    let ids: Vec<Uuid> = session.turns().iter().map(|turn| turn.id()).collect();
    reply
        .turns
        .iter()
        .map(|sent| ids.iter().position(|id| *id == sent.id()).unwrap())
        .collect()
}

fn markers(reply: &TurnsReply) -> Vec<bool> {
    reply
        .turns
        .iter()
        .map(|turn| matches!(turn, ReplyTurn::TooLarge { .. }))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_stops_near_the_cap_and_keeps_the_turns_nearest_the_requested_place() {
    let f = Fixture::new(instant("answer")).await;
    // Three of these fit in about 1 MiB, and four do not.
    let texts = vec!["x".repeat(300 * 1024); 8];
    let (mut client, _, child) = stored_turns(&f, texts, false).await;
    let turn = |at: usize| child.turns()[at].id();

    for (range, kept) in [
        (TurnRange::First { n: n(30) }, [0, 1, 2]),
        (TurnRange::Last { n: n(30) }, [5, 6, 7]),
        (
            TurnRange::Before {
                n: n(30),
                turn: turn(5),
            },
            [2, 3, 4],
        ),
        (
            TurnRange::After {
                n: n(30),
                turn: turn(2),
            },
            [3, 4, 5],
        ),
        (
            TurnRange::Around {
                n: n(30),
                turn: turn(4),
            },
            [3, 4, 5],
        ),
        (
            TurnRange::Around {
                n: n(30),
                turn: turn(0),
            },
            [0, 1, 2],
        ),
    ] {
        // The last turns need a follow.
        if matches!(range, TurnRange::Last { .. }) {
            client
                .attach_snapshot(child.delegation().unwrap().delegating_session_id)
                .await;
        }
        let reply = client.turns(child.id(), range).await;
        assert_eq!(places(&reply, &child), kept, "{range:?}");
        assert_eq!(reply.more_before, kept[0] > 0, "{range:?}");
        assert_eq!(reply.more_after, kept[2] < 7, "{range:?}");
    }
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_between_the_soft_cap_and_the_line_limit_is_sent_whole() {
    let f = Fixture::new(instant("answer")).await;
    let texts = vec!["a".into(), "x".repeat(2 << 20)];
    let (mut client, id, child) = stored_turns(&f, texts, false).await;
    client.attach_snapshot(id).await;

    let last = client.turns(child.id(), TurnRange::Last { n: n(30) }).await;
    let first = client
        .turns(child.id(), TurnRange::First { n: n(30) })
        .await;

    assert_eq!(places(&last, &child), [1]);
    assert_eq!(markers(&last), [false]);
    assert!(last.more_before && !last.more_after);
    assert_eq!(places(&first, &child), [0]);
    assert!(!first.more_before && first.more_after);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_over_the_line_limit_is_a_marker_and_its_neighbours_can_be_read() {
    let f = Fixture::new(instant("answer")).await;
    let texts = vec![
        "a".into(),
        "x".repeat(100_000),
        // Under the limit until JSON escapes it.
        "\"".repeat(40_000),
        // Under the limit until the rest of the reply is counted.
        "x".repeat(LIMIT - 300),
        "c".into(),
    ];
    let (mut client, id, child) = stored_turns(&f, texts, true).await;
    client.attach_snapshot(id).await;
    let big = child.turns()[1].id();

    let last = client.turns(child.id(), TurnRange::Last { n: n(30) }).await;
    let alone = client
        .turns(child.id(), TurnRange::Around { n: n(1), turn: big })
        .await;

    assert_eq!(places(&last, &child), [0, 1, 2, 3, 4]);
    assert_eq!(markers(&last), [false, true, true, true, false]);
    assert_eq!(places(&alone, &child), [1]);
    assert_eq!(markers(&alone), [true]);
    assert!(alone.more_before && alone.more_after);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_turns_error_is_distinct_and_leaves_the_connection_usable() {
    let f = Fixture::new(instant("answer")).await;
    let (mut client, id, child) = stored_turns(&f, vec!["a".into()], false).await;
    let mut root = Session::default();
    root.set_id_for_test(id);
    let unreadable = finished_child(&root, "b");
    miso_session::seed_log(&store(&f), &unreadable);
    std::fs::write(store(&f).child_log_path(id, unreadable.id()), "not a log\n").unwrap();
    let first = TurnRange::First { n: n(1) };
    let ask = |session_id, range| ClientCall::Turns(TurnsParams { session_id, range });

    let unknown_session = client.call(ask(Uuid::new_v4(), first)).await;
    let turn = Uuid::new_v4();
    let unknown_turn = client
        .call(ask(child.id(), TurnRange::Before { n: n(1), turn }))
        .await;
    let bad_log = client.call(ask(unreadable.id(), first)).await;
    let request = Uuid::new_v4();
    let mut zero = serde_json::to_value(ClientMessage {
        id: request,
        call: ask(child.id(), first),
    })
    .unwrap();
    zero["params"]["range"]["First"]["n"] = json!(0);
    client.writer.send(&zero).await.unwrap();
    let (answered, no_turns) = client.recv().await;

    assert!(
        matches!(
            unknown_session,
            Err(RpcError::Server(ServerError::NotFound { .. }))
        ),
        "{unknown_session:?}"
    );
    assert!(
        matches!(
            unknown_turn,
            Err(RpcError::Server(ServerError::UnknownTurn { .. }))
        ),
        "{unknown_turn:?}"
    );
    assert!(
        matches!(bad_log, Err(RpcError::Server(ServerError::Corrupt { .. }))),
        "{bad_log:?}"
    );
    assert_eq!(answered, Some(request));
    assert!(
        matches!(no_turns, Err(RpcError::InvalidParams(_))),
        "{no_turns:?}"
    );
    assert_eq!(client.turns(child.id(), first).await.turns.len(), 1);
    client.leave().await;
    f.settle().await;
}
