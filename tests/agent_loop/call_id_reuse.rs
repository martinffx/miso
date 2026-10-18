use crate::common::*;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::protocol::Command;
use miso::agent::types::{CallSettings, Session};
use miso::provider::types::{ProviderEvent, StopReason};
use uuid::Uuid;

fn todo_call_stream(item_id: &str, call_id: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::ToolCallStarted {
            item_id: item_id.to_string(),
            call_id: call_id.to_string(),
            name: "todo".to_string(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: item_id.to_string(),
            arguments: r#"{"todos":[]}"#.to_string(),
        },
        done(),
    ]
}

fn done() -> ProviderEvent {
    ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }
}

fn assistant_turns(session: &Session) -> usize {
    session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .filter(|turn| turn.as_assistant().is_some())
        .count()
}

#[tokio::test]
async fn provider_call_id_reused_from_an_earlier_turn_is_a_protocol_error_and_session_stays_writable()
 {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(todo_call_stream("item_1", "call_reused")),
            StreamScript::Finite(vec![done()]),
            StreamScript::Finite(todo_call_stream("item_2", "call_reused")),
            StreamScript::Finite(vec![done()]),
        ],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));
    let enqueue = |text: &str| {
        cmd_tx
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: text.into(),
            })
            .unwrap();
    };

    enqueue("one");
    wait_for_snapshot(&mut event_rx, 2000, |session| {
        assistant_turns(session) == 1 && !session.has_active_assistant_turn()
    })
    .await;

    // The provider reuses the first turn's call_id: protocol error.
    enqueue("two");
    let after_reuse = wait_for_error_and_snapshot(&mut event_rx, 2000, |session| {
        assistant_turns(session) == 2 && !session.has_active_assistant_turn()
    })
    .await;
    let call_ids: Vec<_> = after_reuse
        .turns()
        .iter()
        .map(|turn| &**turn)
        .flat_map(provider_tool_items)
        .map(|tool| tool.call_id().to_owned())
        .collect();
    assert_eq!(call_ids, vec!["call_reused".to_string()]);

    // The stored session is still readable and the agent still accepts work.
    flush_store(&store).await;
    store.read(after_reuse.id()).unwrap();
    enqueue("three");
    let last = wait_for_snapshot(&mut event_rx, 2000, |session| {
        assistant_turns(session) == 3 && !session.has_active_assistant_turn()
    })
    .await;
    flush_store(&store).await;
    assert_eq!(
        store.read(last.id()).unwrap().session.turns().len(),
        last.turns().len()
    );

    drop(cmd_tx);
    let _ = handle.await;
}
