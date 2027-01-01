//! `find` through the Server: which Sessions it searches, and that a new one cancels the old.

use super::turns::LAST;
use super::*;
use crate::test_support::child_running;
use miso_client::{FilesParams, FindParams, ServerError};
use miso_core::find::Found;
use miso_session::writer_faults_for_next_opened_log_under;

fn find(session_id: Uuid, query: &str) -> ClientCall {
    ClientCall::Find(FindParams {
        session_id,
        query: query.to_owned().try_into().unwrap(),
    })
}

impl Client {
    async fn find(&mut self, session_id: Uuid, query: &str) -> Found {
        match self.call(find(session_id, query)).await {
            Ok(ServerResult::Found(found)) => found,
            other => panic!("expected matches, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_a_running_subagent_and_a_finished_one_can_be_searched() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::SpawnChild(gate.clone())).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    // A root with no log yet holds nothing.
    assert_eq!(client.find(id, "delegate").await, Found::default());
    client.attach_snapshot(id).await;
    client.submit(id, "delegate").await;
    let probe = f.probe(id).await;
    eventually("the child runs", || child_running(&probe)).await;
    let child = probe.feed().children().sessions()[0].session.id();

    let root = client.find(id, "DELEGATE").await;
    assert_eq!(root.total, 1, "{root:?}");
    client.find(child, "done").await;

    gate.open();
    until_session(&probe, |session| !delivered(session).is_empty()).await;
    eventually("the child's feed is gone", || {
        probe.feed().children().get(child).is_none()
    })
    .await;

    let finished = client.find(child, "done").await;
    assert_eq!(finished.total, 1, "{finished:?}");
    let turns = client.turns(child, LAST).await;
    assert_eq!(
        finished.matches[0].turn_id,
        turns.turns.last().unwrap().id()
    );
    let unknown = client.call(find(Uuid::new_v4(), "done")).await;
    assert!(
        matches!(unknown, Err(RpcError::Server(ServerError::NotFound { .. }))),
        "{unknown:?}"
    );

    drop(probe);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_find_cancels_the_running_one_and_others_are_answered_meanwhile() {
    let f = Fixture::new(instant("hi there")).await;
    // The flush of a paused writer holds a search until the test lets it go on.
    let writer = writer_faults_for_next_opened_log_under(f.tmp.path());
    let (mut client, id) = f.open(OpenStart::New).await;
    client.submit(id, "hello").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "hi there")).await;
    // The writer is idle first: a pause does not hold a write already under way.
    probe.feed().flush_blocking().unwrap();
    let paused = writer.pause();
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());

    client.send(first, find(id, "hello")).await;
    client.send(second, find(id, "hi")).await;
    let files = client
        .call(ClientCall::Files(FilesParams { session_id: id }))
        .await;
    assert!(matches!(files, Ok(ServerResult::Files(_))), "{files:?}");
    drop(paused);
    let answers = [client.recv().await, client.recv().await];

    for (answered, outcome) in answers {
        match outcome {
            Err(error) => {
                assert_eq!(answered, Some(first));
                assert_eq!(error, RpcError::Server(ServerError::Cancelled));
            }
            Ok(ServerResult::Found(found)) => {
                assert_eq!(answered, Some(second));
                assert_eq!(found.total, 1, "{found:?}");
            }
            Ok(other) => panic!("expected matches, got {other:?}"),
        }
    }

    drop(probe);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_acp_main_is_searched_while_its_external_prompt_runs() {
    let f = super::acp::delegating_main().await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let main = f.probe(id).await;
    client.submit(id, "busy").await;
    let store = main.store();
    until_session(&main, |s| {
        store.children(id).unwrap().len() == 2 && s.has_pending_child_results()
    })
    .await;

    let found = client.find(id, "BUSY").await;

    assert_eq!(found.total, 1, "{found:?}");
    // Main's prompt was still running when it was searched: it is held until released.
    until_session(&main, |s| s.has_work_to_stop()).await;
    std::fs::write(f.launch().join("release-child"), "").unwrap();
    std::fs::write(f.launch().join("release-main"), "").unwrap();
    until_session(&main, |s| {
        !s.has_pending_child_results()
            && !s.has_submitting_child_results()
            && !s.has_work_to_stop()
            && !main.feed().children().any_open()
    })
    .await;
    drop(main);
    client.leave().await;
    f.settle().await;
}
