use crate::common::*;
use chrono::Utc;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::session_runtime::StartupSessionMode;
use miso::agent::types::{CallSettings, ToolItemStatus, TurnStatus, UserMessage};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::fs;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

fn question_calls(count: usize, hanging: bool) -> StreamScript {
    let mut events = Vec::new();
    for index in 0..count {
        let item_id = format!("question_{index}");
        events.push(ProviderEvent::ToolCallStarted {
            item_id: item_id.clone(),
            call_id: format!("call_question_{index}"),
            name: "question".into(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone { item_id, arguments: serde_json::json!({"questions":[{"id":"q", "question":"Choose?", "options":[{"label":"Rust"}]}]}).to_string() });
    }
    if hanging {
        StreamScript::Hanging(events)
    } else {
        events.push(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        StreamScript::Finite(events)
    }
}

async fn next_question_event(
    events: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> miso::agent::protocol::QuestionEvent {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(AgentEvent::Question(event)) => return event,
                Some(AgentEvent::Error(error)) => panic!("unexpected agent error: {error}"),
                Some(_) => {}
                None => panic!("agent disconnected before question event"),
            }
        }
    })
    .await
    .expect("question event timed out")
}

#[tokio::test]
async fn question_queues_correlates_and_continues_after_durable_answers() {
    use miso::agent::protocol::{QuestionEvent, QuestionId, QuestionResponse};
    use miso::agent::question::QuestionReply;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![
            question_calls(2, false),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("done".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id: first, .. } = next_question_event(&mut agent.events).await
    else {
        panic!("expected question")
    };
    // Neither a mismatched Session nor malformed coverage can consume the waiter.
    for response in [
        QuestionResponse {
            id: QuestionId {
                session_id: Uuid::new_v4(),
                ..first
            },
            reply: QuestionReply::Declined {},
        },
        QuestionResponse {
            id: first,
            reply: QuestionReply::Answered {
                answers: Default::default(),
            },
        },
    ] {
        let id = response.id;
        agent
            .commands
            .send(Command::QuestionResponse(response))
            .unwrap();
        assert!(
            matches!(next_question_event(&mut agent.events).await, QuestionEvent::Failed { id: actual, .. } if actual == id)
        );
    }
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id: first,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id: first }
    );
    let saved = store.read(first.session_id).unwrap().session;
    assert_eq!(
        saved
            .provider_tool_item(first.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_deref()
            .unwrap(),
        &serde_json::json!({"outcome":"declined"})
    );
    let QuestionEvent::Presented { id: second, .. } = next_question_event(&mut agent.events).await
    else {
        panic!("expected next question")
    };
    assert_ne!(first, second);
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id: first,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert!(
        matches!(next_question_event(&mut agent.events).await, QuestionEvent::Failed { id, .. } if id == first)
    );
    agent.commands.send(Command::QuestionResponse(QuestionResponse { id: second, reply: serde_json::from_value(serde_json::json!({"outcome":"answered", "answers":{"q":{"kind":"option", "option_index":0, "note":" keep "}}})).unwrap() })).unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id: second }
    );
    let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
        !s.is_in_flight() && s.turns().len() == 2 && !s.has_open_tool_item()
    })
    .await;
    assert_eq!(finished.turns().len(), 2);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_reply_is_processed_while_provider_stream_remains_open() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::QuestionReply;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id }
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_runtime_cancellation_withdraws_without_declining() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(2, true)],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    agent.commands.send(Command::Cancel).unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Withdrawn { id }
    );
    let saved = store.read(id.session_id).unwrap().session;
    assert_eq!(
        saved.tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_persistence_retries_before_acknowledging_and_continuing_once() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![
            question_calls(1, false),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    // Block only the session store so the completed answer must remain in memory.
    let directory = store
        .session_path(id.session_id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = directory.with_extension("backup");
    fs::rename(&directory, &backup).unwrap();
    fs::write(&directory, "unavailable").unwrap();
    let expected = serde_json::json!({"outcome":"answered", "answers": {
        "q":{"kind":"option", "option_index":0, "label":"Rust", "note":"keep café"}
    }});
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id,
            reply: serde_json::from_value(serde_json::json!({"outcome":"answered", "answers": {
                "q":{"kind":"option", "option_index":0, "note":" keep café "}
            }}))
            .unwrap(),
        }))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match agent.events.recv().await.expect("agent disconnected") {
                AgentEvent::Error(error) => {
                    assert!(error.to_string().contains("session persistence failed"));
                    break;
                }
                AgentEvent::Question(event) => panic!("question settled before saving: {event:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    // Wait through a retry and check that no success or repeated error is published.
    let while_blocked =
        tokio::time::timeout(std::time::Duration::from_millis(1100), agent.events.recv()).await;
    let retained = !agent.task.is_finished();
    let calls_before_recovery = agent.observations.prompts.lock().unwrap().len();
    fs::remove_file(&directory).unwrap();
    fs::rename(&backup, &directory).unwrap();
    assert!(
        while_blocked.is_err(),
        "unexpected event while save was blocked: {while_blocked:?}"
    );
    assert!(retained, "agent discarded the completed answer");
    assert_eq!(calls_before_recovery, 1);
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id }
    );
    let saved = store.read(id.session_id).unwrap().session;
    assert_eq!(
        saved
            .provider_tool_item(id.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_deref(),
        Some(&expected)
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match agent.events.recv().await.expect("agent disconnected") {
                AgentEvent::SessionSnapshot(session)
                    if session.turns().get(1).and_then(assistant_turn_status)
                        == Some(TurnStatus::Finalized) =>
                {
                    break;
                }
                AgentEvent::Question(event) => panic!("duplicate question event: {event:?}"),
                AgentEvent::Error(error) => panic!("unexpected error: {error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let prompts = agent.observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    let outputs: Vec<_> = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } if call_id == "call_question_0" => {
                Some(output)
            }
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(outputs[0]).unwrap(),
        expected
    );
    agent.commands.send(Command::Shutdown).unwrap();
    while let Some(event) =
        tokio::time::timeout(std::time::Duration::from_secs(5), agent.events.recv())
            .await
            .unwrap()
    {
        assert!(
            !matches!(event, AgentEvent::Question(_)),
            "question reopened or completed twice"
        );
    }
    agent.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn question_progresses_with_one_slot_and_exhausted_capacity() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::QuestionReply;
    for concurrent_tools in [1, 2] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start_with_limits(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![
                question_calls(3, false),
                StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }]),
            ],
            ToolLimits {
                concurrent_tools,
                ..ToolLimits::default()
            },
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        for _ in 0..3 {
            let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
            else {
                panic!("expected question")
            };
            assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
            agent
                .commands
                .send(Command::QuestionResponse(QuestionResponse {
                    id,
                    reply: QuestionReply::Declined {},
                }))
                .unwrap();
            assert_eq!(
                next_question_event(&mut agent.events).await,
                QuestionEvent::Completed { id }
            );
        }
        wait_for_snapshot(&mut agent.events, 5000, |s| {
            !s.is_in_flight() && s.turns().len() == 2
        })
        .await;
        assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn question_does_not_block_independent_tools_or_provider_events() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("context.txt"), "context").unwrap();
    let store = session_store(root.path());
    let StreamScript::Hanging(mut events) = question_calls(1, true) else {
        unreachable!()
    };
    events.extend([
        ProviderEvent::ToolCallStarted {
            item_id: "read_1".into(),
            call_id: "call_read_1".into(),
            name: "read".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "read_1".into(),
            arguments: serde_json::json!({"path":"context.txt"}).to_string(),
        },
        ProviderEvent::TextDelta("still streaming".into()),
    ]);
    let mut agent = ShellTestAgent::start_with_limits(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![StreamScript::Hanging(events)],
        ToolLimits {
            concurrent_tools: 2,
            ..ToolLimits::default()
        },
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    let mut saved = store.read(id.session_id).unwrap().session;
    if !saved
        .turns()
        .iter()
        .flat_map(provider_tool_items)
        .any(|tool| tool.name() == "read" && tool.status() == ToolItemStatus::Completed)
    {
        saved = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns()
                .iter()
                .flat_map(provider_tool_items)
                .any(|tool| tool.name() == "read" && tool.status() == ToolItemStatus::Completed)
        })
        .await;
    }
    assert_eq!(
        saved.tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Running)
    );
    assert!(
        serde_json::to_string(&saved)
            .unwrap()
            .contains("still streaming")
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn question_session_changes_withdraw_and_reject_late_replies() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::QuestionReply;
    for switch in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let replacement = finalized_session("other", "done");
        store
            .write(&stored_record(replacement.clone(), Utc::now()))
            .unwrap();
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, true)],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("expected question")
        };
        agent
            .commands
            .send(if switch {
                Command::SwitchSession(replacement.id())
            } else {
                Command::NewSession
            })
            .unwrap();
        assert_eq!(
            next_question_event(&mut agent.events).await,
            QuestionEvent::Withdrawn { id }
        );
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id,
                reply: QuestionReply::Declined {},
            }))
            .unwrap();
        assert!(
            matches!(next_question_event(&mut agent.events).await, QuestionEvent::Failed { id: actual, .. } if actual == id)
        );
        assert_eq!(
            store
                .read(id.session_id)
                .unwrap()
                .session
                .tool_item_status(id.tool_item_id),
            Some(ToolItemStatus::Interrupted)
        );
        assert_eq!(store.read(replacement.id()).unwrap().session, replacement);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn question_shutdown_and_channel_closure_release_all_calls() {
    use miso::agent::protocol::QuestionEvent;
    for closure in ["shutdown", "commands", "events"] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, true)],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("expected question")
        };
        match closure {
            "shutdown" => agent.commands.send(Command::Shutdown).unwrap(),
            "commands" => drop(agent.commands),
            _ => agent.events.close(),
        }
        if closure != "events" {
            assert_eq!(
                next_question_event(&mut agent.events).await,
                QuestionEvent::Withdrawn { id }
            );
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), agent.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let saved = store.read(id.session_id).unwrap().session;
        assert_eq!(
            saved.tool_item_status(id.tool_item_id),
            Some(ToolItemStatus::Interrupted)
        );
        assert!(!saved.has_open_tool_item());
    }
}

#[tokio::test]
async fn question_provider_failure_withdraws_the_live_questionnaire() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let release = Arc::new(Notify::new());
    let StreamScript::Hanging(events) = question_calls(2, true) else {
        unreachable!()
    };
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![StreamScript::Gated(
            events,
            release.clone(),
            ProviderEvent::Error(ProviderError::Internal("provider failed".into())),
        )],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    release.notify_one();
    let mut failed = false;
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), agent.events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            AgentEvent::Error(_) => failed = true,
            AgentEvent::Question(event) => {
                assert_eq!(event, QuestionEvent::Withdrawn { id });
                break;
            }
            _ => {}
        }
    }
    assert!(failed);
    assert_eq!(
        store
            .read(id.session_id)
            .unwrap()
            .session
            .tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn question_respects_common_argument_limits() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start_with_limits(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
        ToolLimits {
            arguments_bytes: 1,
            ..ToolLimits::default()
        },
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session
            .turns()
            .iter()
            .flat_map(provider_tool_items)
            .any(|tool| tool.name() == "question" && tool.status() == ToolItemStatus::Failed)
    })
    .await;
    let tool = snapshot
        .turns()
        .iter()
        .flat_map(provider_tool_items)
        .find(|tool| tool.name() == "question")
        .unwrap();
    assert_eq!(
        tool.result().unwrap().code.as_deref(),
        Some("invalid_arguments")
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn question_supports_injected_custom_registry_in_custom_mode() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::{QuestionClient, QuestionReply};
    use miso::agent::tools::question::QuestionTool;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);
    let (client, requests) = QuestionClient::channel();
    let mut registry = miso::tool::ToolRegistry::default();
    registry
        .register(Arc::new(QuestionTool::new(client)))
        .unwrap();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let task = tokio::spawn(
        miso::agent::loop_task::agent_task_with_modes_and_question_tools(
            command_rx,
            event_tx,
            ScriptedProvider::new(vec![question_calls(1, true)], observations.clone()),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::with_configured(vec![
                PromptMode::new("custom", "Custom", "custom instructions").unwrap(),
            ]),
            "custom".into(),
            InstructionSet::default(),
            Arc::new(registry),
            ToolLimits::default(),
            Some(requests),
        ),
    );
    commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut events).await else {
        panic!("expected question")
    };
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec!["question"]]
    );
    commands
        .send(Command::QuestionResponse(QuestionResponse {
            id,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert_eq!(
        next_question_event(&mut events).await,
        QuestionEvent::Completed { id }
    );
    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn question_complete_results_continue_once_and_replay_without_registration() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    for declined in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let request = serde_json::json!({"questions": [
            {"id":"language", "question":"Which language?", "options":[{"label":"Rust"}]},
            {"id":"alternative", "question":"Which alternative?", "options":[{"label":"Default"}]},
            {"id":"later", "question":"When?", "options":[{"label":"Now"}]}
        ]});
        let reply = if declined {
            serde_json::json!({"outcome":"declined"})
        } else {
            serde_json::json!({"outcome":"answered", "answers": {
                "language":{"kind":"option","option_index":0,"note":" keep dependencies "},
                "alternative":{"kind":"none","note":" café\nelsewhere "},
                "later":{"kind":"skipped"}
            }})
        };
        let expected = if declined {
            reply.clone()
        } else {
            serde_json::json!({"outcome":"answered", "answers": {
                "language":{"kind":"option","option_index":0,"label":"Rust","note":"keep dependencies"},
                "alternative":{"kind":"none","note":"café\nelsewhere"},
                "later":{"kind":"skipped"}
            }})
        };
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![
                StreamScript::Finite(vec![
                    ProviderEvent::ToolCallStarted {
                        item_id: "question".into(),
                        call_id: "question_call".into(),
                        name: "question".into(),
                    },
                    ProviderEvent::ToolCallArgumentsDone {
                        item_id: "question".into(),
                        arguments: request.to_string(),
                    },
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
                StreamScript::Finite(vec![
                    ProviderEvent::TextDelta("continued".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
            ],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("missing question")
        };
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id,
                reply: serde_json::from_value(reply).unwrap(),
            }))
            .unwrap();
        assert_eq!(
            next_question_event(&mut agent.events).await,
            QuestionEvent::Completed { id }
        );
        let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(finished.turns().len(), 2);
        let prompts = agent.observations.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        let outputs: Vec<_> = prompts[1]
            .iter()
            .filter_map(|turn| match turn {
                PromptTurn::ToolOutput { call_id, output } if call_id == "question_call" => {
                    Some(output)
                }
                _ => None,
            })
            .collect();
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(outputs[0]).unwrap(),
            expected
        );
        let saved = store.read(id.session_id).unwrap().session;
        let output = saved
            .provider_tool_item(id.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap();
        assert!(output.text.is_empty());
        assert_eq!(output.data.as_deref(), Some(&expected));
        agent.shutdown().await;

        let (runtime, recovered) =
            start_runtime(store.clone(), StartupSessionMode::Resume(id.session_id));
        let observations = ProviderObservations::default();
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
            command_rx,
            event_tx,
            ScriptedProvider::new(
                vec![StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])],
                observations.clone(),
            ),
            CallSettings::default(),
            recovered,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(miso::tool::ToolRegistry::default()),
            ToolLimits::default(),
        ));
        commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("continue"),
            })
            .unwrap();
        wait_for_snapshot(&mut events, 5000, |s| {
            s.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert!(observations.tool_names.lock().unwrap()[0].is_empty());
        let replay = observations.prompts.lock().unwrap()[0].clone();
        assert!(replay.iter().any(|turn| matches!(turn, PromptTurn::ToolOutput { call_id, output } if call_id == "question_call" && serde_json::from_str::<serde_json::Value>(output).unwrap() == expected)));
        commands.send(Command::Shutdown).unwrap();
        while let Some(event) = events.recv().await {
            assert!(!matches!(event, AgentEvent::Question(_)));
        }
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn question_crash_recovery_interrupts_without_reopening() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("missing question")
    };
    assert_eq!(
        store
            .read(id.session_id)
            .unwrap()
            .session
            .tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Running)
    );
    agent.task.abort();
    assert!(agent.task.await.unwrap_err().is_cancelled());
    let mut resumed = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::Resume(id.session_id),
        vec![],
    );
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match resumed.events.recv().await.unwrap() {
                AgentEvent::Question(_) => panic!("reopened a recovered questionnaire"),
                AgentEvent::SessionSnapshot(session)
                    if session.tool_item_status(id.tool_item_id)
                        == Some(ToolItemStatus::Interrupted) =>
                {
                    break session;
                }
                AgentEvent::Error(error) => panic!("recovery failed: {error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(!recovered.has_open_tool_item());
    assert_eq!(store.read(id.session_id).unwrap().session, recovered);
    resumed.commands.send(Command::Shutdown).unwrap();
    while let Some(event) =
        tokio::time::timeout(std::time::Duration::from_secs(5), resumed.events.recv())
            .await
            .unwrap()
    {
        assert!(
            !matches!(event, AgentEvent::Question(_)),
            "reopened a recovered questionnaire"
        );
    }
    resumed.task.await.unwrap().unwrap();
    assert!(resumed.observations.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn question_queue_coexists_with_approval_and_running_shell() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let StreamScript::Hanging(mut script) = question_calls(2, true) else {
        unreachable!()
    };
    let StreamScript::Finite(shell) = shell_calls(&[("shell", "printf independent")]) else {
        unreachable!()
    };
    script.extend(shell);
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![
            StreamScript::Finite(script),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask and run"),
        })
        .unwrap();
    let (first, shell_id) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut question = None;
        let mut shell = None;
        loop {
            match agent.events.recv().await.unwrap() {
                AgentEvent::Question(QuestionEvent::Presented { id, .. }) => {
                    assert!(question.replace(id).is_none());
                }
                AgentEvent::ApprovalBatch(Some(batch)) => shell = Some(batch.calls[0].tool_item_id),
                AgentEvent::Error(error) => panic!("{error}"),
                _ => {}
            }
            if let (Some(question), Some(shell)) = (question, shell) {
                break (question, shell);
            }
        }
    })
    .await
    .unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: shell_id,
            approved: true,
        })
        .unwrap();
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.tool_item_status(shell_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert_eq!(
        snapshot.tool_item_status(first.tool_item_id),
        Some(ToolItemStatus::Running)
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    let mut current = first;
    for index in 0..2 {
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id: current,
                reply: miso::agent::question::QuestionReply::Declined {},
            }))
            .unwrap();
        assert_eq!(
            next_question_event(&mut agent.events).await,
            QuestionEvent::Completed { id: current }
        );
        if index == 0 {
            let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
            else {
                panic!("missing queued question")
            };
            assert_ne!(id, first);
            current = id;
        }
    }
    let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(finished.turns().len(), 2);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_reply_and_cancellation_race_release_waiters() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    for cancel_first in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, true)],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("missing question")
        };
        let reply = Command::QuestionResponse(QuestionResponse {
            id,
            reply: miso::agent::question::QuestionReply::Declined {},
        });
        let commands = if cancel_first {
            [Command::Cancel, reply]
        } else {
            [reply, Command::Cancel]
        };
        for command in commands {
            agent.commands.send(command).unwrap();
        }
        let stopped = wait_for_snapshot(&mut agent.events, 5000, |s| {
            !s.is_in_flight() && !s.has_open_tool_item()
        })
        .await;
        assert!(
            provider_tool_items(&stopped.turns()[1])
                .iter()
                .all(|tool| matches!(
                    tool.status(),
                    ToolItemStatus::Interrupted
                        | ToolItemStatus::Cancelled
                        | ToolItemStatus::Completed
                ))
        );
        assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
        agent.shutdown().await;
    }
}
