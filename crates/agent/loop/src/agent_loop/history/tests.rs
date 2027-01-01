use super::super::harness::{ChannelProvider, LoopHarness, turns::terminal_child};
use super::super::root_subagent_tests::{CompletingChild, RootProvider};
use super::*;
use crate::command::{Command, Read, ReadError};
use miso_core::project::Project;
use miso_core::protocol::{Action, Reply};
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::session_log::SessionUpdate;
use miso_core::types::event::LiveDelta;
use miso_core::types::{Item, RunOutcome, Turn};
use miso_session::{Attachment, ChildFeeds, LiveSession, SessionStore, Start};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(5);

type Answers = mpsc::UnboundedReceiver<Result<Read, ReadError>>;

fn read(harness: &LoopHarness, id: Uuid) -> Answers {
    let (reply, answers) = mpsc::unbounded_channel();
    harness.send_command(Command::Read {
        session_id: id,
        reply,
    });
    answers
}

async fn answer(mut answers: Answers) -> Result<Arc<Session>, ReadError> {
    let read = tokio::time::timeout(WAIT, answers.recv())
        .await
        .expect("the read is answered in time")
        .expect("the read is answered");
    read.map(session_of)
}

fn session_of(read: Read) -> Arc<Session> {
    match read {
        Read::Stored { session, .. } => session,
        Read::Followed(followed) => match followed.attachment().start {
            Start::Snapshot { session, .. } => Arc::new(*session),
            Start::Events(_) => panic!("a read starts on a snapshot"),
        },
    }
}

fn root() -> (
    LoopHarness,
    mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) {
    let (streams, calls) = mpsc::unbounded_channel();
    let harness = LoopHarness::root(
        ChannelProvider(streams),
        Arc::new(CompletingChild),
        Vec::new(),
    );
    (harness, calls)
}

/// The log of a finished Subagent of the harness's root, as an earlier run left it.
async fn finished_subagent(harness: &LoopHarness, child: Session) {
    LiveSession::start_child(harness.store.clone(), child)
        .unwrap()
        .close()
        .await
        .unwrap();
}

fn child_of(harness: &LoopHarness) -> Session {
    terminal_child(
        harness.root,
        RunOutcome::Completed {
            response: "done".into(),
        },
    )
}

#[tokio::test]
async fn several_requests_for_one_subagent_replay_its_log_once() {
    let (harness, _calls) = root();
    let (one, two) = (child_of(&harness), child_of(&harness));
    let (first_id, second_id) = (one.id(), two.id());
    finished_subagent(&harness, one).await;
    finished_subagent(&harness, two).await;

    let reads = [
        read(&harness, first_id),
        read(&harness, second_id),
        read(&harness, first_id),
    ];
    // A request whose asker has gone fails nothing.
    drop(read(&harness, first_id));
    let [a, b, c] = reads;
    let (a, b, c) = (
        answer(a).await.unwrap(),
        answer(b).await.unwrap(),
        answer(c).await.unwrap(),
    );
    assert!(Arc::ptr_eq(&a, &c), "one replay answers both");
    assert_eq!((a.id(), b.id()), (first_id, second_id));

    // Nothing holds the history once the TTL has passed.
    let held = Arc::downgrade(&a);
    drop((a, b, c));
    assert!(held.upgrade().is_some(), "the loop keeps it for a while");
    tokio::time::pause();
    tokio::time::sleep(miso_core::session_cache::TTL + Duration::from_secs(1)).await;
    assert!(held.upgrade().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_loop_answers_a_cancel_while_a_subagents_log_is_loading() {
    let (harness, mut calls) = root();
    let child = child_of(&harness);
    let id = child.id();
    finished_subagent(&harness, child).await;
    // A pipe for a log: its replay waits until the test writes the log into it.
    let path = harness.store.child_log_path(harness.root, id);
    let log = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    harness.send(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "go".into(),
    });
    let _stream = tokio::time::timeout(WAIT, calls.recv()).await.unwrap();

    let mut reading = read(&harness, id);
    let cancelled = harness.request(harness.cancel_action());
    let reply = tokio::time::timeout(WAIT, cancelled)
        .await
        .unwrap()
        .unwrap();

    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    assert!(reading.try_recv().is_err(), "the load is still running");
    std::fs::write(&path, log).unwrap();
    assert_eq!(answer(reading).await.unwrap().id(), id);
}

#[tokio::test]
async fn a_failed_load_is_reported_to_every_waiting_request_and_the_next_tries_again() {
    let (harness, _calls) = root();
    let child = child_of(&harness);
    let id = child.id();

    let (one, two) = (read(&harness, id), read(&harness, id));
    assert!(answer(one).await.is_err());
    assert!(answer(two).await.is_err());

    finished_subagent(&harness, child).await;
    assert_eq!(answer(read(&harness, id)).await.unwrap().id(), id);
}

fn answered(session: &Session, text: &str) -> bool {
    session.turns().iter().any(|turn| {
        matches!(&**turn, Turn::Assistant(assistant) if format!("{assistant:?}").contains(text))
    })
}

#[tokio::test]
async fn a_subagent_messaged_while_cached_is_answered_by_its_own_loop() {
    let (streams, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        RootProvider(AtomicUsize::new(0), false),
        Arc::new(ChannelProvider(streams)),
        Vec::new(),
    );
    let reply = |stream: mpsc::UnboundedSender<ProviderEvent>, text: &str| {
        stream.send(ProviderEvent::TextDelta(text.into())).unwrap();
        stream
            .send(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            })
            .unwrap();
    };
    harness.send(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "go".into(),
    });
    let first = tokio::time::timeout(WAIT, calls.recv()).await.unwrap();
    let id = harness.child_started(1).await;
    reply(first.unwrap(), "first answer");
    let results = |session: &Session| {
        session
            .turns()
            .iter()
            .filter(|turn| matches!(&***turn, Turn::DelegatedResult(_)))
            .count()
    };
    harness.session_until(|session| results(session) == 1).await;
    let cached = answer(read(&harness, id)).await.unwrap();
    assert!(answered(&cached, "first answer"));

    harness.send_to(
        id,
        Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "again".into(),
        },
    );
    let second = tokio::time::timeout(WAIT, calls.recv()).await.unwrap();
    let running = answer(read(&harness, id)).await.unwrap();
    assert!(running.turns().len() > cached.turns().len());

    reply(second.unwrap(), "second answer");
    harness.session_until(|session| results(session) == 2).await;
    let after = answer(read(&harness, id)).await.unwrap();
    assert!(answered(&after, "second answer"), "the old copy is gone");
}

#[tokio::test]
async fn a_load_overtaken_by_a_message_is_neither_cached_nor_answered() {
    let parent = Uuid::new_v4();
    let session = |text: &str| {
        terminal_child(
            parent,
            RunOutcome::Completed {
                response: text.into(),
            },
        )
    };
    let old = session("old");
    let (id, new) = (old.id(), old.clone());
    let mut history = History::default();
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().join("state"),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let running = LiveSession::start_child(store, new).unwrap();
    let (none, children) = (ChildFeeds::default(), ChildFeeds::default());
    children.insert(id, running.feed_handle());
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (reply, mut answers) = mpsc::unbounded_channel();
    let stale = old.clone();
    history.read(&none, id, reply, move || {
        held.recv_timeout(WAIT).ok();
        Ok((1, stale))
    });

    history.restarted(&children, id);
    release.send(()).unwrap();
    let answered = answers.recv().await.unwrap();
    assert!(matches!(answered, Ok(Read::Followed(_))));
    let _ = tokio::time::timeout(Duration::from_millis(200), history.step()).await;

    let (reply, answers) = mpsc::unbounded_channel();
    history.read(&none, id, reply, || Err(ReadError::Io("read again".into())));
    let _ = tokio::time::timeout(Duration::from_millis(200), history.step()).await;
    assert!(
        answer(answers).await.is_err(),
        "the stale copy is not cached"
    );
}

/// The text of every assistant item of `session`.
fn said(session: &Session) -> String {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items())
        .filter_map(|item| match &**item {
            Item::Response(response) => Some(response.text().into_owned()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_read_while_a_call_streams_holds_each_piece_or_is_followed_by_it() {
    let (harness, mut calls) = root();
    harness.send(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "go".into(),
    });
    let stream = tokio::time::timeout(WAIT, calls.recv())
        .await
        .unwrap()
        .unwrap();
    let piece = |text: &str| stream.send(ProviderEvent::TextDelta(text.into())).unwrap();
    let mut earlier = followed(&harness).await;
    piece("a");
    piece("b");
    // Both pieces are in: the next read is between them and the rest.
    let mut streamed = String::new();
    while streamed != "ab" {
        streamed.push_str(&chunk(&mut earlier).await);
    }
    let mut reply = followed(&harness).await;
    let Start::Snapshot { session, .. } = &reply.start else {
        panic!("a read starts on a snapshot");
    };
    let mut got = said(session);
    assert_eq!(got, "ab");

    piece("c");
    piece("d");
    while got.len() < 4 {
        got.push_str(&chunk(&mut reply).await);
    }
    assert_eq!(got, "abcd");
}

async fn followed(harness: &LoopHarness) -> Attachment {
    let mut answers = read(harness, harness.root);
    match tokio::time::timeout(WAIT, answers.recv()).await.unwrap() {
        Some(Ok(Read::Followed(followed))) => followed.attachment(),
        _ => panic!("the root is followed"),
    }
}

/// The text of the next streamed piece of `attachment`.
async fn chunk(attachment: &mut Attachment) -> String {
    loop {
        let update = tokio::time::timeout(WAIT, attachment.recv())
            .await
            .unwrap()
            .unwrap()
            .expect("the feed is open");
        if let SessionUpdate::Delta {
            delta: LiveDelta::TextChunk { text, .. },
            ..
        } = update
        {
            return text;
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_finished_subagents_read_makes_its_log_private_again() {
    use std::os::unix::fs::PermissionsExt;
    let (harness, _calls) = root();
    let child = child_of(&harness);
    let id = child.id();
    miso_session::seed_log(&harness.store, &child);
    let path = harness.store.child_log_path(harness.root, id);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(*answer(read(&harness, id)).await.unwrap(), child);

    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
