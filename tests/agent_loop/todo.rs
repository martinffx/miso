use crate::common::*;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::loop_task::agent_task_with_modes_and_shell;
use miso::agent::protocol::Command;
use miso::agent::types::{CallSettings, ToolItemStatus};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::types::{ProviderEvent, StopReason};
use std::path::PathBuf;
use uuid::Uuid;

#[tokio::test]
async fn default_todo_tool_executes_without_approval_in_every_mode() {
    for mode in ["code", "plan", "custom"] {
        let dir = tempfile::tempdir().unwrap();
        let store = session_store(dir.path());
        let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
        let observations = ProviderObservations::default();
        let arguments =
            serde_json::json!({"todos": [{"content": "Inspect", "status": "in_progress"}]})
                .to_string();
        let provider = ScriptedProvider::new(
            vec![
                StreamScript::Finite(vec![
                    ProviderEvent::ToolCallStarted {
                        item_id: "todo_1".into(),
                        call_id: "call_1".into(),
                        name: "todo".into(),
                    },
                    ProviderEvent::ToolCallArgumentsDone {
                        item_id: "todo_1".into(),
                        arguments: arguments.clone(),
                    },
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
                StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }]),
            ],
            observations.clone(),
        );
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(agent_task_with_modes_and_shell(
            command_rx,
            event_tx,
            provider,
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::with_configured(vec![
                PromptMode::new("custom", "Custom", "custom").unwrap(),
            ]),
            mode.into(),
            InstructionSet::default(),
            dir.path().to_path_buf(),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
        ));
        commands
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "Track progress".into(),
            })
            .unwrap();
        let settled = wait_for_snapshot(&mut events, 2000, |session| {
            session
                .turns()
                .iter()
                .map(|turn| &**turn)
                .flat_map(provider_tool_items)
                .any(|tool| {
                    tool.name() == "todo"
                        && matches!(
                            tool.status(),
                            ToolItemStatus::Completed | ToolItemStatus::Failed
                        )
                })
        })
        .await;
        let tool = settled
            .turns()
            .iter()
            .map(|turn| &**turn)
            .flat_map(provider_tool_items)
            .find(|tool| tool.name() == "todo")
            .unwrap();
        assert_eq!(tool.status(), ToolItemStatus::Completed, "{mode}: {tool:?}");
        assert_eq!(
            serde_json::json!(settled.todos()),
            serde_json::from_str::<serde_json::Value>(&arguments).unwrap()["todos"]
        );
        flush_store(&store).await;
        assert_eq!(
            store.read(settled.id()).unwrap().session.todos(),
            settled.todos()
        );
        assert!(
            observations.tool_names.lock().unwrap()[0]
                .iter()
                .any(|name| name == "todo")
        );
        wait_for_snapshot(&mut events, 2000, |session| {
            !session.has_active_assistant_turn()
        })
        .await;
        {
            let contexts = observations.runtime_contexts.lock().unwrap();
            assert!(contexts[0].todos.is_empty());
            assert_eq!(
                contexts[1].todos,
                settled.todos().iter().cloned().collect::<Vec<_>>()
            );
        }
        commands.send(Command::Shutdown).unwrap();
        while events.recv().await.is_some() {}
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn todo_provider_context_tracks_replacement_invalid_input_and_clearing() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let accepted = serde_json::json!({"todos": [{"content": "Work", "status": "in_progress"}]});
    let mut scripts = Vec::new();
    for (index, arguments) in [
        accepted.clone(),
        serde_json::json!({"todos": [{"content": " ", "status": "done"}]}),
        serde_json::json!({"todos": []}),
    ]
    .into_iter()
    .enumerate()
    {
        scripts.push(StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: format!("todo_{index}"),
                call_id: format!("call_{index}"),
                name: "todo".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: format!("todo_{index}"),
                arguments: arguments.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]));
    }
    scripts.push(StreamScript::Finite(vec![ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }]));
    let mut agent =
        ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, scripts);
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "Track work".into(),
        })
        .unwrap();
    let final_session = wait_for_snapshot(&mut agent.events, 2000, |session| {
        !session.has_active_assistant_turn()
            && session
                .turns()
                .iter()
                .map(|turn| &**turn)
                .flat_map(provider_tool_items)
                .count()
                == 3
    })
    .await;
    {
        let contexts = agent.observations.runtime_contexts.lock().unwrap();
        assert_eq!(contexts.len(), 4);
        assert!(contexts[0].todos.is_empty());
        assert_eq!(serde_json::json!(contexts[1].todos), accepted["todos"]);
        assert_eq!(contexts[1], contexts[2]);
        assert!(contexts[3].todos.is_empty());
    }
    assert!(final_session.todos().is_empty());
    flush_store(&store).await;
    assert!(
        store
            .read(final_session.id())
            .unwrap()
            .session
            .todos()
            .is_empty()
    );
    assert_eq!(
        final_session.turns().len(),
        2,
        "runtime context must not create Turns"
    );
    let tools: Vec<_> = final_session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .flat_map(provider_tool_items)
        .collect();
    assert_eq!(tools[1].result().unwrap().code(), Some("invalid_arguments"));
    assert_eq!(
        tools[0].result().unwrap().output().unwrap().data.as_deref(),
        Some(&accepted)
    );
    agent.shutdown().await;
}
