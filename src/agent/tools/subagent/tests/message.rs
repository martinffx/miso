//! The `message` action: what it answers for a running, an idle and an ending Subagent, and how
//! it waits when the message is held. The coordinator answers the waiting call itself.

use super::*;
use crate::agent::subagents::Confirmation;
use crate::agent::subagents::delivery::Delivery;
use crate::agent::types::Turn;
use crate::tool::ToolCancellation;
use std::time::Duration;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(5);

/// Delivers `message` to Subagent `id` and answers at once: the coordinator's `deliver` seam is
/// test-only, so the tests build it on production `begin_delivery` here.
async fn deliver(handle: &SubagentHandle, id: Uuid, message: Message) -> Delivery {
    crate::agent::subagents::delivery::answered(handle.begin_delivery(id, message)).await
}

fn message(id: Uuid, prompt: &str) -> Value {
    json!({"action":"message", "agent_id":id, "prompt":prompt})
}

async fn finished(f: &mut Fixture, id: Uuid) {
    tokio::time::timeout(WAIT, async {
        loop {
            if let ChildEvent::Finished {
                child_session_id, ..
            } = f.events.recv().await.unwrap()
                && child_session_id == id
            {
                return;
            }
        }
    })
    .await
    .expect("the Subagent finishes");
}

/// A Subagent whose first Assignment is over and which main has confirmed, so it is idle.
async fn idle_subagent(f: &mut Fixture) -> Uuid {
    let id = id_of(&execute(f, start()).await.unwrap());
    f.release.notify_one();
    finished(f, id).await;
    f.owner.handle().confirm(id, Confirmation::Imported);
    id
}

/// A Subagent whose first Assignment is over and which main has not confirmed: it is ending.
async fn ending_subagent(f: &mut Fixture) -> Uuid {
    let id = id_of(&execute(f, start()).await.unwrap());
    f.release.notify_one();
    finished(f, id).await;
    id
}

/// A call that has asked for and been given its gate, and has handed its message to the
/// coordinator. The test runs on one thread, so a yield lets the call run up to its wait, and a
/// request that the coordinator answers at once proves it took the message first.
async fn waiting_call(
    f: &Fixture,
    id: Uuid,
    args: Value,
) -> (JoinHandle<Result<ToolOutput, ToolError>>, ToolCancellation) {
    let tool = f.registry.lookup("subagent", &args, "code").unwrap();
    let (context, mut runtime) = ToolContext::channel(f.item);
    let task = tokio::spawn(async move { tool.execute(args, context).await });
    let gate = runtime.requests.recv().await.unwrap();
    gate.decision.send(Ok(())).unwrap();
    tokio::task::yield_now().await;
    let blank = Message {
        id: Uuid::new_v4(),
        text: " ".into(),
        from: crate::agent::protocol::Sender::Main,
    };
    assert_eq!(
        deliver(&f.owner.handle(), id, blank).await,
        Delivery::Refused(Rejection::Blank)
    );
    assert!(!task.is_finished(), "an ending Subagent holds the message");
    (task, runtime.cancellation)
}

#[tokio::test]
async fn a_message_to_a_running_subagent_is_steered_and_is_plain_text() {
    let f = fixture(true);
    let id = id_of(&execute(&f, start()).await.unwrap());

    for text in ["/clear", "!ls"] {
        let output = execute(&f, message(id, text)).await.unwrap();
        assert_eq!(
            *output.data.unwrap(),
            json!({"agent_id":id, "status":"steered"})
        );
    }

    f.owner.flush_children().await;
    let child = f
        .store
        .read_child(f.owner.delegating_session_id, id)
        .unwrap()
        .session;
    let said = child
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::User(user) => Some(user.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(said.contains("/clear") && said.contains("!ls"), "{said}");
    assert!(
        child
            .turns()
            .iter()
            .filter_map(|turn| turn.as_user())
            .all(|user| user.tool_items().is_empty()),
        "a message is plain text, not a shell call"
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_message_to_an_idle_subagent_starts_a_new_assignment() {
    let mut f = fixture(true);
    let id = idle_subagent(&mut f).await;

    let output = execute(&f, message(id, "next")).await.unwrap();

    assert_eq!(
        *output.data.unwrap(),
        json!({"agent_id":id, "status":"started"})
    );
    f.release.notify_one();
    finished(&mut f, id).await;
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_held_message_that_is_refused_returns_the_reason_as_plain_text() {
    let mut f = fixture(true);
    let id = ending_subagent(&mut f).await;
    let (call, _cancel) = waiting_call(&f, id, message(id, "later")).await;

    f.owner.handle().confirm(id, Confirmation::Failed);

    let result = tokio::time::timeout(WAIT, call).await.unwrap().unwrap();
    assert!(
        matches!(&result, Err(ToolError::Failure { code, message })
            if code == "subagent_error" && message == "the subagent cannot take messages now"),
        "{result:?}"
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_the_call_ends_the_wait() {
    let mut f = fixture(true);
    let id = ending_subagent(&mut f).await;
    let (call, cancel) = waiting_call(&f, id, message(id, "later")).await;

    cancel.cancel();

    let result = tokio::time::timeout(WAIT, call).await.unwrap().unwrap();
    assert!(
        matches!(result, Err(ToolError::Cancelled { .. })),
        "{result:?}"
    );
    // The abandoned message is dropped when the list is taken: it opens nothing, so a new one does.
    f.owner.handle().confirm(id, Confirmation::Imported);
    let again = Message {
        id: Uuid::new_v4(),
        text: "again".into(),
        from: crate::agent::protocol::Sender::Main,
    };
    assert_eq!(
        deliver(&f.owner.handle(), id, again).await,
        Delivery::Started,
        "the cancelled call's message opened no Assignment"
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_unknown_subagent_and_the_limit_are_refused_in_plain_text() {
    let mut f = fixture(true);
    let unknown = execute(&f, message(Uuid::new_v4(), "hello")).await;
    assert!(
        matches!(&unknown, Err(ToolError::Failure { message, .. }) if message == "unknown subagent"),
        "{unknown:?}"
    );

    // The limit is 1: a running Subagent holds it, so the idle one cannot start.
    let idle = idle_subagent(&mut f).await;
    execute(&f, start()).await.unwrap();
    let limited = execute(&f, message(idle, "again")).await;
    assert!(
        matches!(&limited, Err(ToolError::Failure { message, .. })
            if message.contains("agents.max_concurrent")),
        "{limited:?}"
    );
    f.owner.shutdown().await.unwrap();
}
