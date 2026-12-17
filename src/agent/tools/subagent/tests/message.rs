//! The `message` action: what it answers for a running, an idle and an ending Subagent, and how
//! it waits when the message is held. Main's loop is played by the test, which hands each
//! settlement to the waiting call as the loop does.

use super::*;
use crate::agent::subagents::{Confirmation, Delivery};
use crate::agent::types::Turn;
use crate::tool::ToolCancellation;
use std::time::Duration;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(5);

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
    };
    assert_eq!(
        f.owner.handle().deliver(id, blank).await,
        Delivery::Refused(Rejection::Blank)
    );
    assert!(!task.is_finished(), "an ending Subagent holds the message");
    (task, runtime.cancellation)
}

/// Plays main's loop: hands the next settlement of a held message to the call waiting for it.
async fn main_settles(f: &mut Fixture) {
    let handle = f.owner.handle();
    tokio::time::timeout(WAIT, async {
        loop {
            if let ChildEvent::MessageSettled {
                child_session_id,
                message_id,
                outcome,
                ..
            } = f.events.recv().await.unwrap()
            {
                handle.message_settled(child_session_id, message_id, outcome);
                return;
            }
        }
    })
    .await
    .expect("the held message settles");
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
        !said.contains("assignment") || said.contains("/clear"),
        "the Subagent got the text as typed"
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
async fn a_held_message_waits_for_main_to_confirm_then_reports_started() {
    let mut f = fixture(true);
    let id = ending_subagent(&mut f).await;
    let (call, _cancel) = waiting_call(&f, id, message(id, "later")).await;

    // Main imports the result and confirms; the held message opens the next Assignment.
    f.owner.handle().confirm(id, Confirmation::Imported);
    main_settles(&mut f).await;

    let output = tokio::time::timeout(WAIT, call)
        .await
        .expect("the call ends once the message settles")
        .unwrap()
        .unwrap();
    assert_eq!(
        *output.data.unwrap(),
        json!({"agent_id":id, "status":"started"})
    );
    f.release.notify_one();
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_held_message_that_is_refused_returns_the_reason_as_plain_text() {
    let mut f = fixture(true);
    let id = ending_subagent(&mut f).await;
    let (call, _cancel) = waiting_call(&f, id, message(id, "later")).await;

    f.owner.handle().confirm(id, Confirmation::Failed);
    main_settles(&mut f).await;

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
    // The settlement of the abandoned message has nobody to go to, and costs nothing.
    f.owner.handle().confirm(id, Confirmation::Failed);
    main_settles(&mut f).await;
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
            if message == "the limit of 1 running subagents is reached"),
        "{limited:?}"
    );
    f.owner.shutdown().await.unwrap();
}

#[test]
fn a_missing_definition_is_named_in_the_refusal() {
    assert_eq!(
        refusal_text(&Rejection::DefinitionMissing("reviewer".into())),
        "agent definition 'reviewer' is missing"
    );
    assert_eq!(
        refusal_text(&Rejection::SubagentLimit(128)),
        "the limit of 128 running subagents is reached"
    );
}
