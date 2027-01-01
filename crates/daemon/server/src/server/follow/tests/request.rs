//! A Client asking for one Subagent with `subagent`: what it gets when the Subagent ended before,
//! during or after the request, when it is on a later Assignment, and when the request repeats.

use super::*;
use crate::server::read::finished_lines;
use futures::FutureExt;
use miso_core::protocol::AgentError;
use miso_core::types::{
    AgentColor, ContextBreakdown, ContextFill, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session,
};
use std::sync::Arc;

fn completed(response: &str) -> RunOutcome {
    RunOutcome::Completed {
        response: response.into(),
    }
}

/// A Subagent of `root` on Assignment 0, open.
fn child_of(root: Uuid) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root,
            "spawn-1".into(),
            "general".into(),
            Some(AgentColor::Red),
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

/// The root's follow, watching a fresh root `LiveSession`, with the child feeds the test fills.
async fn root_follow(store: SessionStore) -> (LiveSession, Uuid, Follow, ChildFeeds) {
    let root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let root_id = root.session().id();
    let children = ChildFeeds::default();
    let mut follow = Follow::new(root_id, children.clone(), store);
    follow.watch(root.attach(None).await.unwrap());
    (root, root_id, follow, children)
}

/// Settles `running`'s Assignment with `outcome`.
fn settle(running: &mut LiveSession, outcome: RunOutcome) {
    running.change(|draft| {
        draft
            .apply_decider(|session| session.settle_delegation(outcome))
            .unwrap()
    });
}

/// Announces `child` of the root as started, as the loop does with its latest metadata.
fn announce_started(root: &mut LiveSession, child: &LiveSession) {
    let delegation = child.session().delegation().unwrap().clone();
    let session_id = child.session().id();
    root.change(|draft| {
        draft.emit(LiveChange::ChildStarted {
            session_id,
            delegation,
        })
    });
}

/// Announces `child` of the root as ended with `outcome`.
fn announce_ended(root: &mut LiveSession, child: Uuid, outcome: RunOutcome) {
    root.change(|draft| {
        draft.emit(LiveChange::ChildEnded {
            session_id: child,
            outcome,
            context_breakdown: None,
        })
    });
}

/// Reads `follow` until `done` accepts a message, with that message last.
async fn read_past(
    follow: &mut Follow,
    done: impl Fn(&ServerMessage) -> bool,
) -> Vec<ServerMessage> {
    let mut read = Vec::new();
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), follow.next())
            .await
            .expect("the follow sends the next message");
        let message = next.expect("the follow has not ended");
        let last = done(&message);
        read.push(message);
        if last {
            return read;
        }
    }
}

fn is_child_started(message: &ServerMessage, child: Uuid) -> bool {
    matches!(
        message,
        ServerMessage::SessionUpdate {
            update: Update::Live {
                change: LiveChange::ChildStarted { session_id, .. },
                ..
            },
            ..
        } if *session_id == child
    )
}

fn is_child_ended(message: &ServerMessage, child: Uuid) -> bool {
    matches!(
        message,
        ServerMessage::SessionUpdate {
            update: Update::Live {
                change: LiveChange::ChildEnded { session_id, .. },
                ..
            },
            ..
        } if *session_id == child
    )
}

/// Whether `message` is one of `child`'s own updates.
fn is_of(message: &ServerMessage, child: Uuid) -> bool {
    matches!(
        message,
        ServerMessage::SessionUpdate { session_id, .. } if *session_id == child
    )
}

/// Has `child` set a Mode and end, announces its end and reads to it, by when everything it will
/// send has arrived. Checks that it came once: every line after `seq`, in order, and one Mode.
async fn assert_followed_once(
    mut root: LiveSession,
    follow: &mut Follow,
    store: &SessionStore,
    mut child: LiveSession,
    seq: Seq,
) {
    let (root_id, child_id) = (root.session().id(), child.session().id());
    child.change(|draft| draft.emit(LiveChange::Mode("plan".into())));
    // Until it goes quiet, so a second follow has attached before the feed closes.
    let mut seen = Vec::new();
    let quiet = std::time::Duration::from_millis(100);
    while let Ok(Some(message)) = tokio::time::timeout(quiet, follow.next()).await {
        seen.push(message);
    }
    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    child.close().await.unwrap();
    announce_ended(&mut root, child_id, completed("first"));
    seen.extend(read_past(follow, |message| is_child_ended(message, child_id)).await);

    let (mut lines, mut modes) = (Vec::new(), 0);
    for message in &seen {
        match message {
            ServerMessage::SessionUpdate { session_id, update } if *session_id == child_id => {
                match update {
                    Update::Committed { lines: sent } => {
                        lines.extend(sent.iter().map(|line| line.seq))
                    }
                    Update::Live {
                        change: LiveChange::Mode(_),
                        ..
                    } => modes += 1,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let log = finished_lines(store, root_id, child_id).await.unwrap();
    let last = log.last().unwrap().seq;
    assert!(last > seq, "the Subagent wrote after the answer");
    assert_eq!(lines, (seq + 1..=last).collect::<Vec<_>>(), "{seen:?}");
    assert_eq!(modes, 1, "{seen:?}");
}

#[tokio::test]
async fn a_subagent_that_ended_before_its_request_answers_from_its_log_with_no_follow() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    let seen = read_past(&mut follow, |message| is_child_started(message, child_id)).await;
    assert!(seen.iter().any(|m| is_child_started(m, child_id)));

    // The Subagent ends, its feed closes and is removed before the request.
    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    let finished = child.session().clone();
    child.close().await.unwrap();
    children.remove(child_id);

    let snapshot = follow.subagent(child_id, Some(&finished)).await.unwrap();

    assert_eq!(snapshot.session_id, child_id);
    assert!(
        snapshot.session.delegation().unwrap().is_settled(),
        "its log holds the outcome"
    );
    assert!(snapshot.seq > 0, "read from its log");
    // Nothing is followed for it: its `ChildEnded` passes at once, and no `Closed` is sent for it.
    announce_ended(&mut root, child_id, completed("first"));
    let seen = read_past(&mut follow, |message| is_child_ended(message, child_id)).await;
    assert!(seen.iter().any(|m| is_child_ended(m, child_id)));
    assert!(
        !seen.iter().any(|m| matches!(
            m,
            ServerMessage::SessionUpdate {
                update: Update::Closed,
                ..
            }
        ) && is_of(m, child_id)),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_subagent_whose_feed_closed_before_its_request_still_answers_its_last_session() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    read_past(&mut follow, |message| is_child_started(message, child_id)).await;

    // The Subagent ends and its feed closes, but the feed is still registered.
    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    let finished = child.session().clone();
    child.close().await.unwrap();
    let snapshot = follow.subagent(child_id, Some(&finished)).await.unwrap();

    assert_eq!(snapshot.session_id, child_id);
    assert!(
        snapshot.session.delegation().unwrap().is_settled(),
        "the answer is the last Session the feed began"
    );
    // The feed reads `Closed`: nothing more comes for the Subagent, and its end passes at once.
    announce_ended(&mut root, child_id, completed("first"));
    let seen = read_past(&mut follow, |message| is_child_ended(message, child_id)).await;
    assert!(seen.iter().any(|m| is_child_ended(m, child_id)));
}

#[tokio::test]
async fn a_subagent_that_ends_after_its_request_sends_its_updates_then_the_roots_end() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    read_past(&mut follow, |message| is_child_started(message, child_id)).await;

    let snapshot = follow.subagent(child_id, None).await.unwrap();
    assert_eq!(snapshot.session_id, child_id);
    assert!(!snapshot.session.delegation().unwrap().is_settled());

    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    child.close().await.unwrap();
    announce_ended(&mut root, child_id, completed("first"));
    let seen = read_past(&mut follow, |message| is_child_ended(message, child_id)).await;

    let last_child = seen
        .iter()
        .rposition(|message| is_of(message, child_id))
        .expect("the Subagent's last update reached the Client");
    let ended = seen
        .iter()
        .position(|message| is_child_ended(message, child_id))
        .expect("the root's end reached the Client");
    assert!(
        last_child < ended,
        "the Subagent's updates come before the root's end: {seen:?}"
    );
    // The last of the Subagent's own messages before the end holds its settled outcome.
    let last_child = seen
        .iter()
        .take(ended)
        .rev()
        .find(|message| is_of(message, child_id))
        .expect("an update of the Subagent");
    let settled = match last_child {
        ServerMessage::SessionUpdate {
            update: Update::Committed { lines },
            ..
        } => lines.iter().any(|line| {
            matches!(
                &line.event,
                miso_core::types::event::SessionEvent::SessionSet(
                    miso_core::types::event::SessionField::DelegationOutcome(_)
                )
            )
        }),
        _ => false,
    };
    assert!(
        settled,
        "the last lines came before the end: {last_child:?}"
    );
}

#[tokio::test]
async fn a_request_during_an_automatic_join_follows_the_subagent_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    // The root's `ChildStarted` is forwarded and the follow joins it: the catch-up step is queued
    // but not yet applied.
    let started = read_past(&mut follow, |message| is_child_started(message, child_id)).await;
    assert!(started.iter().any(|m| is_child_started(m, child_id)));

    // The Client asks for the same Subagent before the join's step is polled.
    let snapshot = follow.subagent(child_id, None).await.unwrap();
    assert_eq!(snapshot.session_id, child_id);

    assert_followed_once(root, &mut follow, &store, child, snapshot.seq).await;
}

#[tokio::test]
async fn a_request_answered_from_the_log_drops_the_subagents_queued_messages() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    let details = Arc::new(ContextBreakdown {
        model: "openai/gpt-test".parse().unwrap(),
        fill: ContextFill {
            used: 23,
            window: Some(200),
        },
        items: Vec::new(),
    });
    child.change(|draft| draft.emit(LiveChange::ContextBreakdown(Some(details))));
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    // The join queues the Subagent's lines and its Context Breakdown: the lines go out first.
    read_past(&mut follow, |message| is_of(message, child_id)).await;

    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    let finished = child.session().clone();
    child.close().await.unwrap();
    children.remove(child_id);
    follow.subagent(child_id, Some(&finished)).await.unwrap();

    announce_ended(&mut root, child_id, completed("first"));
    let seen = read_past(&mut follow, |message| is_child_ended(message, child_id)).await;
    assert!(
        !seen.iter().any(|m| is_of(m, child_id)),
        "nothing older than the answer comes after it: {seen:?}"
    );
}

#[tokio::test]
async fn a_request_while_the_roots_end_is_held_releases_it_once_the_subagent_ended() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    read_past(&mut follow, |message| is_child_started(message, child_id)).await;

    // The Subagent ends and the root announces it while its feed is still open: the end is held.
    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    announce_ended(&mut root, child_id, completed("first"));
    // Read what the follow has ready without waiting: the end is parked, not sent.
    let mut before = Vec::new();
    while let Some(message) = follow.next().now_or_never().flatten() {
        before.push(message);
    }
    assert!(
        !before.iter().any(|m| is_child_ended(m, child_id)),
        "the root's end waits for the Subagent's feed: {before:?}"
    );

    // The feed closes, then the Client asks for the Subagent.
    let finished = child.session().clone();
    child.close().await.unwrap();
    let snapshot = follow.subagent(child_id, Some(&finished)).await.unwrap();
    assert_eq!(snapshot.session_id, child_id);

    let seen = read_past(&mut follow, |message| is_child_ended(message, child_id)).await;
    assert!(
        seen.iter().any(|m| is_child_ended(m, child_id)),
        "the held end is sent: {seen:?}"
    );
}

#[tokio::test]
async fn a_request_on_the_next_assignment_passes_the_old_end_and_follows_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    announce_started(&mut root, &child);
    read_past(&mut follow, |message| is_child_started(message, child_id)).await;

    // Assignment 0 ends and the root announces it, while the Subagent's feed stays open.
    settle(&mut child, completed("first"));
    child.flush().await.unwrap();
    announce_ended(&mut root, child_id, completed("first"));

    // The Subagent is reopened for Assignment 1 and its feed inserted under the same id.
    child.close().await.unwrap();
    children.remove(child_id);
    let mut child = LiveSession::reopen_child(store.clone(), root_id, child_id).unwrap();
    child.change(|draft| {
        draft
            .apply_decider(|session| session.open_assignment())
            .unwrap()
    });
    child.flush().await.unwrap();
    children.insert(child_id, child.feed_handle());
    let open = child.session().clone();
    let snapshot = follow.subagent(child_id, Some(&open)).await.unwrap();
    assert_eq!(
        snapshot.session.delegation().unwrap().assignment_number(),
        1,
        "the answer is the Assignment the Subagent is on"
    );

    // The old end passes at once, and the root's next update arrives while Assignment 1 runs.
    root.change(|draft| draft.emit(LiveChange::Mode("plan".into())));
    let seen = read_past(&mut follow, |message| {
        matches!(
            message,
            ServerMessage::SessionUpdate {
                update: Update::Live {
                    change: LiveChange::Mode(_),
                    ..
                },
                ..
            }
        )
    })
    .await;
    assert!(
        seen.iter().any(|m| is_child_ended(m, child_id)),
        "the old end passes at once: {seen:?}"
    );
    assert!(
        !child.session().delegation().unwrap().is_settled(),
        "Assignment 1 is still open"
    );
}

#[tokio::test]
async fn a_child_started_after_its_request_does_not_follow_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (mut root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    // The Client asks for a Subagent the root has not announced yet.
    let snapshot = follow.subagent(child_id, None).await.unwrap();
    assert_eq!(snapshot.session_id, child_id);

    // Then the root announces it.
    announce_started(&mut root, &child);
    read_past(&mut follow, |message| is_child_started(message, child_id)).await;

    assert_followed_once(root, &mut follow, &store, child, snapshot.seq).await;
}

#[tokio::test]
async fn a_duplicate_request_is_answered_and_the_updates_continue_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());

    let first = follow.subagent(child_id, None).await.unwrap();
    let second = follow.subagent(child_id, None).await.unwrap();
    assert_eq!(first.session_id, child_id);
    assert_eq!(second.session_id, child_id);

    assert_followed_once(root, &mut follow, &store, child, second.seq).await;
}

#[tokio::test]
async fn a_running_subagents_answer_has_its_own_live_state_not_the_roots_copy() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (_root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut child = LiveSession::start_child(store.clone(), child_of(root_id)).unwrap();
    let child_id = child.session().id();
    children.insert(child_id, child.feed_handle());
    // The root's copy is from before the report: open, in another Mode, with an error.
    let copy = child
        .session()
        .clone()
        .apply_live(&LiveChange::Mode("plan".into()))
        .apply_live(&LiveChange::Error(Some(AgentError::Other("stale".into()))));
    let details = Arc::new(ContextBreakdown {
        model: "openai/gpt-test".parse().unwrap(),
        fill: ContextFill {
            used: 23,
            window: Some(200),
        },
        items: Vec::new(),
    });
    child.change(|draft| {
        draft.emit(LiveChange::Mode("code".into()));
        draft.emit(LiveChange::ContextBreakdown(Some(details.clone())));
    });

    let snapshot = follow.subagent(child_id, Some(&copy)).await.unwrap();

    assert_eq!(snapshot.context_breakdown, Some(details));
    assert!(
        matches!(snapshot.live.as_slice(), [LiveChange::Mode(mode)] if mode == "code"),
        "{:?}",
        snapshot.live
    );
}

#[tokio::test]
async fn an_acp_subagent_is_listed_loaded_followed_and_loaded_again_once_it_ends() {
    use miso_core::types::{ExternalPermission, RuntimeCapabilities, SessionRuntime};
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let (_root, root_id, mut follow, children) = root_follow(store.clone()).await;

    let mut draft = miso_core::types::event::SessionDraft::new(child_of(root_id));
    draft
        .apply_decider(|session| {
            session.bind_acp(
                miso_core::config::ProviderId::new("cursor").unwrap(),
                "conversation".to_owned().try_into().unwrap(),
            )
        })
        .unwrap();
    let mut child = LiveSession::start_child(store.clone(), draft.into_parts().0).unwrap();
    let child_id = child.session().id();
    let capabilities = Arc::new(RuntimeCapabilities {
        resume: true,
        ..Default::default()
    });
    let permission = ExternalPermission {
        id: miso_core::types::ItemId::new_v4(),
        call_id: "call".into(),
        title: "Run a command".into(),
        options: Vec::new(),
    };
    child.change(|draft| {
        draft.emit(LiveChange::RuntimeCapabilities(Some(capabilities.clone())));
        draft.emit(LiveChange::ExternalPermissions(Arc::new(vec![
            permission.clone(),
        ])));
    });
    children.insert(child_id, child.feed_handle());
    let listed = miso_client::ListedSubagent::of(child.session()).expect("it is listed");
    assert!(matches!(
        listed.state,
        miso_client::ListedState::Running { .. }
    ));
    follow.listed([(child_id, listed.assignment_number)]);

    let loaded = follow.subagent(child_id, None).await.unwrap();

    assert!(matches!(
        loaded.session.runtime(),
        SessionRuntime::Acp { .. }
    ));
    let shown = loaded
        .live
        .iter()
        .fold(loaded.session.clone(), |session, change| {
            session.apply_live(change)
        });
    assert_eq!(shown.live().runtime_capabilities(), Some(&capabilities));
    assert_eq!(**shown.live().external_permissions(), vec![permission]);

    // It is followed: the answered permission reaches the Client.
    child.change(|draft| draft.emit(LiveChange::ExternalPermissions(Arc::default())));
    read_past(&mut follow, |message| {
        matches!(
            message,
            ServerMessage::SessionUpdate {
                session_id,
                update: Update::Live { change: LiveChange::ExternalPermissions(pending), .. },
            } if *session_id == child_id && pending.is_empty()
        )
    })
    .await;

    settle(&mut child, completed("done"));
    child.flush().await.unwrap();
    let finished = child.session().clone();
    child.close().await.unwrap();
    children.remove(child_id);

    // Loaded from its log, it keeps the conversation a resume reopens.
    let reloaded = follow.subagent(child_id, None).await.unwrap();
    assert_eq!(reloaded.session.runtime(), finished.runtime());
}
