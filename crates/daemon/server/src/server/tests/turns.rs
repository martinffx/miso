//! `turns` through the Server: which loop answers, and that it answers while it works.

use super::*;
use crate::test_support::{McpSetup, child_running};
use miso_client::{TurnRange, TurnsParams, TurnsReply};
use miso_core::types::{McpStatus, Turn};
use std::num::NonZeroUsize;

impl Client {
    pub(super) async fn turns(&mut self, session_id: Uuid, range: TurnRange) -> TurnsReply {
        let params = TurnsParams { session_id, range };
        match self.call(ClientCall::Turns(params)).await {
            Ok(ServerResult::Turns(reply)) => *reply,
            other => panic!("expected turns, got {other:?}"),
        }
    }
}

pub(super) const LAST: TurnRange = TurnRange::Last {
    n: NonZeroUsize::new(30).unwrap(),
};

#[tokio::test(flavor = "multi_thread")]
async fn a_running_and_a_finished_subagent_answer_the_same_request() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::SpawnChild(gate.clone())).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    client.attach_snapshot(id).await;
    client.submit(id, "delegate").await;
    let probe = f.probe(id).await;
    eventually("the child runs", || child_running(&probe)).await;
    let child = probe.feed().children().sessions()[0].session.id();

    let running = client.turns(child, LAST).await;
    let settled = |reply: &TurnsReply| reply.state.session.delegation().unwrap().is_settled();
    assert_eq!(running.state.session.id(), child);
    assert!(running.state.session.turns().is_empty());
    assert!(!settled(&running));

    gate.open();
    let session = until_session(&probe, |session| !delivered(session).is_empty()).await;
    assert_eq!(delivered(&session), [child]);
    eventually("the child's feed is gone", || {
        probe.feed().children().get(child).is_none()
    })
    .await;

    let finished = client.turns(child, LAST).await;
    assert_eq!(finished.state.session.id(), child);
    assert!(settled(&finished));
    assert!(!finished.turns.is_empty());
    assert!(!finished.more_before && !finished.more_after);
    let first = client
        .turns(
            child,
            TurnRange::First {
                n: NonZeroUsize::MIN,
            },
        )
        .await;
    assert_eq!(first.turns, finished.turns[..1]);

    drop(probe);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_and_turns_are_answered_while_a_tool_runs() {
    let f = Fixture::new(Script::HeldShell).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    driver.submit(id, "run it").await;
    let probe = f.probe(id).await;
    let parked = until_session(&probe, |session| !session.awaiting_approvals().is_empty()).await;
    let approval = Action::ToolApproval {
        tool_item_id: parked.awaiting_approvals()[0].id(),
        decision: Decision::Approve { note: None },
    };
    driver.request(id, approval).await;
    until_session(&probe, |session| !session.live().tool_progress().is_empty()).await;

    let (mut client, _) = f.open(OpenStart::Resume { id }).await;
    let attached = client.attach_snapshot(id).await;
    let reply = client.turns(id, LAST).await;

    assert_eq!(attached.session.id(), id);
    assert!(
        reply
            .turns
            .iter()
            .any(|turn| matches!(turn.whole(), Some(Turn::Assistant(_)))),
        "{:?}",
        reply.turns
    );
    // The tool's progress is no part of a turn, so it follows the reply.
    loop {
        if let (from, Update::Delta { delta, .. }) = client.next_update().await
            && matches!(
                delta,
                miso_core::types::event::LiveDelta::ToolProgress { .. }
            )
        {
            assert_eq!(from, id);
            break;
        }
    }

    std::fs::write(f.launch().join("release"), "").unwrap();
    until_session(&probe, |session| answered(session, "done")).await;
    drop(probe);
    client.leave().await;
    driver.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_and_turns_are_answered_while_a_call_is_open() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::HeldTurn(gate.clone())).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    client.submit(id, "hello").await;

    client.attach_snapshot(id).await;
    let reply = client.turns(id, LAST).await;

    assert!(!reply.turns.is_empty());
    let probe = f.probe(id).await;
    gate.open();
    until_session(&probe, |session| answered(session, "done")).await;
    drop(probe);
    client.leave().await;
    f.settle().await;
}

/// A server that never answers, so the root is still starting it.
const SILENT: McpSetup = McpSetup {
    toml: r#"
[mcp.servers.silent]
command = "/bin/sleep"
args = ["30"]
startup_timeout_ms = 3000
"#,
    rules: &[],
};

#[tokio::test(flavor = "multi_thread")]
async fn attach_and_turns_are_answered_while_an_mcp_server_connects() {
    let f = Fixture::with_mcp(instant("hi"), SILENT).await;
    let (mut client, id) = f.open(OpenStart::New).await;

    let attached = client.attach_snapshot(id).await;
    let reply = client.turns(id, LAST).await;

    assert!(reply.turns.is_empty());
    // Both were answered before the server was given up on.
    for snapshot in [&attached, &*reply.state] {
        let state = snapshot.mcp.as_ref().expect("the root has a server");
        assert!(
            matches!(state.servers[0].status, McpStatus::Connecting),
            "{state:?}"
        );
    }
    client.leave().await;
    f.settle().await;
}
