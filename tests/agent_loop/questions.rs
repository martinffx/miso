//! Questions wait in the session: the agent records a completed `question` call as asked, the
//! user's reply settles it, and every assertion here reads commands in and snapshots out.
use crate::common::*;
use chrono::Utc;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{
    AgentEvent, Command, Decision, QuestionEvent, QuestionId, QuestionResponse,
};
use miso::agent::question::QuestionReply;
use miso::agent::types::{CallSettings, Session, ToolItemStatus, TurnStatus};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::fs;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

type Events = tokio::sync::mpsc::Receiver<AgentEvent>;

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

fn done() -> StreamScript {
    StreamScript::Finite(vec![ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }])
}

fn submit(agent: &ShellTestAgent, text: &str) {
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        })
        .unwrap();
}

fn decline(id: QuestionId) -> Command {
    Command::QuestionResponse(QuestionResponse {
        id,
        reply: QuestionReply::Declined {},
    })
}

/// Waits for a snapshot whose completed response holds a question waiting for the user.
async fn wait_for_question(events: &mut Events) -> (QuestionId, Session) {
    let session = wait_for_snapshot(events, 5000, |s| !s.asked_questions().is_empty()).await;
    let (tool_item_id, _) = session.asked_questions().into_iter().next().unwrap();
    (
        QuestionId {
            session_id: session.id(),
            tool_item_id,
        },
        session,
    )
}

/// Waits for the notification that a reply could not be applied.
async fn next_question_failure(events: &mut Events) -> QuestionId {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(AgentEvent::Question(QuestionEvent::Failed { id, .. })) => return id,
                Some(AgentEvent::Error(error)) => panic!("unexpected agent error: {error}"),
                Some(_) => {}
                None => panic!("agent disconnected before the question failure"),
            }
        }
    })
    .await
    .expect("question failure timed out")
}

async fn saved_status(store: &miso::session_store::SessionStore, id: QuestionId) -> ToolItemStatus {
    flush_store(store).await;
    store
        .read(id.session_id)
        .unwrap()
        .session
        .tool_item_status(id.tool_item_id)
        .unwrap()
}

fn question_output(prompt: &[PromptTurn], call_id: &str) -> serde_json::Value {
    let outputs: Vec<_> = prompt
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput {
                call_id: actual,
                output,
            } if actual == call_id => Some(output),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 1, "{call_id}");
    serde_json::from_str(outputs[0]).unwrap()
}

#[tokio::test]
async fn questions_wait_in_the_session_and_each_answer_settles_one_in_order() {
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
    submit(&agent, "ask");
    let (first, waiting) = wait_for_question(&mut agent.events).await;
    // Both calls wait in the session; the user is offered them one at a time, in call order.
    let tools = provider_tool_items(&waiting.turns()[1]);
    assert_eq!(tools[0].id(), first.tool_item_id);
    assert!(
        tools
            .iter()
            .all(|tool| tool.status() == ToolItemStatus::Running)
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);

    // Neither a mismatched Session, a call that is not a waiting question, nor malformed
    // coverage can settle it. (Any waiting question may be answered, not only the offered one.)
    for response in [
        QuestionResponse {
            id: QuestionId {
                session_id: Uuid::new_v4(),
                ..first
            },
            reply: QuestionReply::Declined {},
        },
        QuestionResponse {
            id: QuestionId {
                tool_item_id: Uuid::new_v4(),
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
        assert_eq!(next_question_failure(&mut agent.events).await, id);
    }

    // Declining the first settles only it; the second is offered next.
    agent.commands.send(decline(first)).unwrap();
    let (second, after_first) = wait_for_question(&mut agent.events).await;
    assert_ne!(second, first);
    assert_eq!(
        after_first.tool_item_status(first.tool_item_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    flush_store(&store).await;
    let saved = store.read(first.session_id).unwrap().session;
    assert_eq!(
        saved
            .provider_tool_item(first.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .as_deref()
            .unwrap(),
        &serde_json::json!({"outcome":"declined"})
    );

    // Answering the last open question continues the response exactly once.
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id: second,
            reply: serde_json::from_value(serde_json::json!({"outcome":"answered", "answers": {
                "q":{"kind":"option", "option_index":0, "note":" keep café "}
            }}))
            .unwrap(),
        }))
        .unwrap();
    wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let prompts = agent.observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        question_output(&prompts[1], "call_question_0"),
        serde_json::json!({"outcome":"declined"})
    );
    assert_eq!(
        question_output(&prompts[1], "call_question_1"),
        serde_json::json!({"outcome":"answered", "answers": {
            "q":{"kind":"option", "option_index":0, "label":"Rust", "note":"keep café"}
        }})
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn a_reply_while_the_response_is_still_streaming_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
    );
    submit(&agent, "ask");
    // The call is recorded as waiting, but nothing is offered until the response is complete.
    let session = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns()
            .iter()
            .map(|turn| &**turn)
            .flat_map(provider_tool_items)
            .any(|tool| tool.name() == "question" && tool.status() == ToolItemStatus::Running)
    })
    .await;
    assert!(session.asked_questions().is_empty());
    let id = QuestionId {
        session_id: session.id(),
        tool_item_id: provider_tool_items(&session.turns()[1])[0].id(),
    };
    agent.commands.send(decline(id)).unwrap();
    assert_eq!(next_question_failure(&mut agent.events).await, id);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn interrupting_withdraws_a_waiting_question_without_declining_it() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(2, false)],
    );
    submit(&agent, "ask");
    let (id, _) = wait_for_question(&mut agent.events).await;
    agent.commands.send(Command::Cancel).unwrap();
    let stopped = wait_for_snapshot(&mut agent.events, 5000, |s| {
        !s.has_open_tool_item() && s.asked_questions().is_empty()
    })
    .await;
    assert_eq!(
        stopped.tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(saved_status(&store, id).await, ToolItemStatus::Interrupted);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);

    // A late reply cannot revive it.
    agent.commands.send(decline(id)).unwrap();
    assert_eq!(next_question_failure(&mut agent.events).await, id);
    agent.shutdown().await;
}

#[tokio::test]
async fn a_failed_save_leaves_the_question_waiting_and_a_retry_settles_it() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, false), done()],
    );
    submit(&agent, "ask");
    let (id, _) = wait_for_question(&mut agent.events).await;
    // Block only the session store so the answer cannot be saved.
    let directory = store
        .session_path(id.session_id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = directory.with_extension("backup");
    fs::rename(&directory, &backup).unwrap();
    fs::write(&directory, "unavailable").unwrap();
    agent.commands.send(decline(id)).unwrap();
    let mut saw_error = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match agent.events.recv().await.expect("agent disconnected") {
                AgentEvent::Error(error) => {
                    assert!(error.to_string().contains("session persistence failed"));
                    saw_error = true;
                }
                AgentEvent::Question(QuestionEvent::Failed { id: failed, .. }) => {
                    assert_eq!(failed, id);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(saw_error);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);

    // With the store back, the same question is still waiting and the retry settles it.
    fs::remove_file(&directory).unwrap();
    fs::rename(&backup, &directory).unwrap();
    assert_eq!(saved_status(&store, id).await, ToolItemStatus::Running);
    agent.commands.send(decline(id)).unwrap();
    wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(saved_status(&store, id).await, ToolItemStatus::Completed);
    let prompts = agent.observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        question_output(&prompts[1], "call_question_0"),
        serde_json::json!({"outcome":"declined"})
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn questions_progress_with_one_slot_and_exhausted_capacity() {
    for concurrent_tools in [1, 2] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start_with_limits(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(3, false), done()],
            ToolLimits {
                concurrent_tools: NonZeroUsize::new(concurrent_tools).unwrap(),
                ..ToolLimits::default()
            },
        );
        submit(&agent, "ask");
        // A waiting question never holds a tool slot, so all three are answerable in turn.
        for _ in 0..3 {
            let (id, _) = wait_for_question(&mut agent.events).await;
            assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
            agent.commands.send(decline(id)).unwrap();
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
async fn a_new_session_withdraws_the_question_and_rejects_late_replies() {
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
        vec![question_calls(2, false)],
    );
    submit(&agent, "ask");
    let (id, _) = wait_for_question(&mut agent.events).await;
    submit(&agent, "/clear");
    wait_for_snapshot(&mut agent.events, 5000, |s| s.id() != id.session_id).await;
    agent.commands.send(decline(id)).unwrap();
    assert_eq!(next_question_failure(&mut agent.events).await, id);
    assert_eq!(saved_status(&store, id).await, ToolItemStatus::Interrupted);
    flush_store(&store).await;
    assert_eq!(store.read(replacement.id()).unwrap().session, replacement);
    agent.shutdown().await;
}

#[tokio::test]
async fn shutdown_and_channel_closure_release_waiting_questions() {
    for closure in ["shutdown", "commands", "events"] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, false)],
        );
        submit(&agent, "ask");
        let (id, _) = wait_for_question(&mut agent.events).await;
        match closure {
            "shutdown" => agent.commands.send(Command::Shutdown).unwrap(),
            "commands" => drop(agent.commands),
            _ => agent.events.close(),
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), agent.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        flush_store(&store).await;
        let saved = store.read(id.session_id).unwrap().session;
        assert_eq!(
            saved.tool_item_status(id.tool_item_id),
            Some(ToolItemStatus::Interrupted),
            "{closure}"
        );
        assert!(!saved.has_open_tool_item(), "{closure}");
    }
}

#[tokio::test]
async fn a_provider_failure_withdraws_the_waiting_questions() {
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
    submit(&agent, "ask");
    let waiting = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns()
            .iter()
            .map(|turn| &**turn)
            .flat_map(provider_tool_items)
            .filter(|tool| tool.name() == "question" && tool.status() == ToolItemStatus::Running)
            .count()
            == 2
    })
    .await;
    let ids: Vec<_> = provider_tool_items(&waiting.turns()[1])
        .iter()
        .map(|tool| tool.id())
        .collect();
    release.notify_one();
    let mut failed = false;
    let mut withdrawn = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !(failed && withdrawn) {
            match agent.events.recv().await.unwrap() {
                AgentEvent::Error(_) => failed = true,
                AgentEvent::SessionSnapshot(session) => {
                    withdrawn |= ids.iter().all(|id| {
                        session.tool_item_status(*id) == Some(ToolItemStatus::Interrupted)
                    });
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(failed);
    flush_store(&store).await;
    let saved = store.read(waiting.id()).unwrap().session;
    assert!(!saved.has_open_tool_item());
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
            arguments_bytes: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    );
    submit(&agent, "ask");
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session
            .turns()
            .iter()
            .map(|turn| &**turn)
            .flat_map(provider_tool_items)
            .any(|tool| tool.name() == "question" && tool.status() == ToolItemStatus::Failed)
    })
    .await;
    let tool = snapshot
        .turns()
        .iter()
        .map(|turn| &**turn)
        .flat_map(provider_tool_items)
        .find(|tool| tool.name() == "question")
        .unwrap();
    assert_eq!(tool.result().unwrap().code(), Some("invalid_arguments"));
    agent.shutdown().await;
}

#[tokio::test]
async fn a_malformed_question_call_fails_and_is_never_asked() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let call = |arguments: &str| {
        vec![
            ProviderEvent::ToolCallStarted {
                item_id: "bad".into(),
                call_id: "call_bad".into(),
                name: "question".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "bad".into(),
                arguments: arguments.into(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]
    };
    for arguments in [
        r#"{"questions":[]}"#,
        r#"{"questions":[{"id":"q","question":" ","options":[{"label":"Yes"}]}]}"#,
        r#"{"questions":42}"#,
        "not json",
    ] {
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![StreamScript::Finite(call(arguments)), done()],
        );
        submit(&agent, "ask");
        let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        let tool = &provider_tool_items(&finished.turns()[1])[0];
        assert_eq!(tool.status(), ToolItemStatus::Failed, "{arguments}");
        assert_eq!(tool.result().unwrap().code(), Some("invalid_arguments"));
        assert!(finished.asked_questions().is_empty());
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn question_supports_injected_custom_registry_in_custom_mode() {
    use miso::agent::tools::question::QuestionTool;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);
    let mut registry = miso::tool::ToolRegistry::default();
    registry.register(Arc::new(QuestionTool::new())).unwrap();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
        command_rx,
        event_tx,
        ScriptedProvider::new(vec![question_calls(1, false), done()], observations.clone()),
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
    ));
    commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "ask".into(),
        })
        .unwrap();
    let (id, _) = wait_for_question(&mut events).await;
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec!["question"]]
    );
    commands.send(decline(id)).unwrap();
    wait_for_snapshot(&mut events, 5000, |s| {
        s.tool_item_status(id.tool_item_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn answered_questions_continue_once_and_replay_without_registration() {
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
                "later":{"kind":"none"}
            }})
        };
        let expected = if declined {
            reply.clone()
        } else {
            serde_json::json!({"outcome":"answered", "answers": {
                "language":{"kind":"option","option_index":0,"label":"Rust","note":"keep dependencies"},
                "alternative":{"kind":"none","note":"café\nelsewhere"},
                "later":{"kind":"none"}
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
        submit(&agent, "ask");
        let (id, _) = wait_for_question(&mut agent.events).await;
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id,
                reply: serde_json::from_value(reply).unwrap(),
            }))
            .unwrap();
        let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(finished.turns().len(), 2);
        let prompts = agent.observations.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        assert_eq!(question_output(&prompts[1], "question_call"), expected);
        flush_store(&store).await;
        let saved = store.read(id.session_id).unwrap().session;
        let output = saved
            .provider_tool_item(id.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output()
            .unwrap();
        assert!(output.text.is_empty());
        assert_eq!(output.data.as_deref(), Some(&expected));
        agent.shutdown().await;

        // A later run replays the stored result with no `question` tool registered.
        flush_store(&store).await;
        let (runtime, recovered) =
            start_runtime(store.clone(), StartupSessionMode::Resume(id.session_id));
        let observations = ProviderObservations::default();
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
            command_rx,
            event_tx,
            ScriptedProvider::new(vec![done()], observations.clone()),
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
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "continue".into(),
            })
            .unwrap();
        wait_for_snapshot(&mut events, 5000, |s| {
            s.turns()
                .get(3)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        assert!(observations.tool_names.lock().unwrap()[0].is_empty());
        let replay = observations.prompts.lock().unwrap()[0].clone();
        assert_eq!(question_output(&replay, "question_call"), expected);
        commands.send(Command::Shutdown).unwrap();
        while events.recv().await.is_some() {}
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn crash_recovery_withdraws_a_waiting_question_without_reopening_it() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, false)],
    );
    submit(&agent, "ask");
    let (id, _) = wait_for_question(&mut agent.events).await;
    assert_eq!(saved_status(&store, id).await, ToolItemStatus::Running);
    agent.task.abort();
    assert!(agent.task.await.unwrap_err().is_cancelled());

    flush_store(&store).await;
    let mut resumed = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::Resume(id.session_id),
        vec![],
    );
    let recovered = wait_for_snapshot(&mut resumed.events, 5000, |s| {
        s.tool_item_status(id.tool_item_id) == Some(ToolItemStatus::Interrupted)
    })
    .await;
    assert!(!recovered.has_open_tool_item());
    assert!(recovered.asked_questions().is_empty());
    flush_store(&store).await;
    assert_eq!(
        store
            .read(id.session_id)
            .unwrap()
            .session
            .durable_snapshot(),
        recovered.durable_snapshot()
    );
    resumed.commands.send(Command::Shutdown).unwrap();
    while let Some(event) =
        tokio::time::timeout(std::time::Duration::from_secs(5), resumed.events.recv())
            .await
            .unwrap()
    {
        if let AgentEvent::SessionSnapshot(session) = event {
            assert!(
                session.asked_questions().is_empty(),
                "reopened a recovered question"
            );
        }
    }
    resumed.task.await.unwrap().unwrap();
    assert!(resumed.observations.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn questions_wait_behind_approvals_and_do_not_block_running_shell() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let StreamScript::Finite(mut script) = question_calls(2, false) else {
        unreachable!()
    };
    let StreamScript::Finite(shell) = shell_calls(&[("shell", "printf independent")]) else {
        unreachable!()
    };
    script.pop();
    script.extend(shell);
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![StreamScript::Finite(script), done()],
    );
    submit(&agent, "ask and run");
    // The shell call needs a decision first; the questions are not offered until it is made.
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    let shell_id = waiting.calls[0].tool_item_id;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: shell_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.tool_item_status(shell_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    // The shell call ran to completion while the questions still wait.
    assert!(snapshot.awaiting_approvals().is_empty());
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    // That same snapshot now offers the first question.
    let (tool_item_id, _) = snapshot
        .asked_questions()
        .into_iter()
        .next()
        .expect("the first question is offered");
    let mut current = QuestionId {
        session_id: snapshot.id(),
        tool_item_id,
    };
    for index in 0..2 {
        agent.commands.send(decline(current)).unwrap();
        if index == 0 {
            let (next, _) = wait_for_question(&mut agent.events).await;
            assert_ne!(next, current);
            current = next;
        }
    }
    let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(finished.turns().len(), 2);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn a_reply_and_a_cancellation_in_either_order_leave_nothing_waiting() {
    for cancel_first in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, false)],
        );
        submit(&agent, "ask");
        let (id, _) = wait_for_question(&mut agent.events).await;
        let reply = decline(id);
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

#[tokio::test]
async fn an_overflowed_response_with_only_a_question_is_interrupted() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start_with_limits(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(2, false)],
        ToolLimits {
            calls_per_turn: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    );
    submit(&agent, "ask");
    // The call over the limit is reported as an error; the question that fit is withdrawn.
    let stopped = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match agent.events.recv().await.unwrap() {
                AgentEvent::SessionSnapshot(session)
                    if session
                        .turns()
                        .get(1)
                        .map(|turn| &**turn)
                        .and_then(assistant_turn_status)
                        == Some(TurnStatus::Interrupted) =>
                {
                    break session;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    // The question that fit was withdrawn rather than offered, and the turn ended.
    assert!(stopped.asked_questions().is_empty());
    assert!(!stopped.has_open_tool_item());
    assert_eq!(
        provider_tool_items(&stopped.turns()[1])[0].status(),
        ToolItemStatus::Interrupted
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn a_question_is_answerable_while_an_approval_still_waits() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let StreamScript::Finite(mut script) = question_calls(1, false) else {
        unreachable!()
    };
    let StreamScript::Finite(shell) = shell_calls(&[("shell", "printf independent")]) else {
        unreachable!()
    };
    script.pop();
    script.extend(shell);
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![StreamScript::Finite(script), done()],
    );
    submit(&agent, "ask and run");
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |s| {
        !s.awaiting_approvals().is_empty() && !s.asked_questions().is_empty()
    })
    .await;
    let shell_id = snapshot.awaiting_approvals()[0].id();
    let (question_id, _) = snapshot.asked_questions().remove(0);
    let session_id = snapshot.id();

    // A call that is not a question cannot be answered.
    agent
        .commands
        .send(decline(QuestionId {
            session_id,
            tool_item_id: shell_id,
        }))
        .unwrap();
    assert_eq!(
        next_question_failure(&mut agent.events).await.tool_item_id,
        shell_id
    );

    // The question settles although the shell call still waits, and the turn does not continue.
    agent
        .commands
        .send(decline(QuestionId {
            session_id,
            tool_item_id: question_id,
        }))
        .unwrap();
    let settled = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.tool_item_status(question_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert_eq!(
        settled.tool_item_status(shell_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert!(settled.asked_questions().is_empty());
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
}
