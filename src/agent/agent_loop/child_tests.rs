use super::harness::{ChannelProvider, HoldTool, LoopHarness, root_channel};
use super::tool_call_assembly::TOOL_CALL_LIMIT_ERROR;
use super::*;
use crate::agent::agent_loop::harness::follower::Follower;
use crate::agent::protocol::Decision;
use crate::agent::shell_permissions::DefaultRules;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::Turn;
use crate::agent::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
};
use crate::project::Project;
use crate::provider::types::ProviderEvent;
use crate::provider::types::{ProviderError, StopReason};
use crate::session_store::SessionStore;
use futures::StreamExt;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Mutex;

struct Scripted {
    events: Mutex<Vec<Vec<ProviderEvent>>>,
    prompts: Arc<Mutex<Vec<crate::agent::projection::PromptProjection>>>,
}
impl Provider for Scripted {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        prompt: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.prompts.lock().unwrap().push(prompt.clone());
        Box::pin(futures::stream::iter(self.events.lock().unwrap().remove(0)))
    }
}

fn child_session(session: &mut Session) -> uuid::Uuid {
    let parent = uuid::Uuid::new_v4();
    *session = Session::delegated_from(
        std::mem::take(session),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect literal @secret.txt".into(),
            },
            "inspection".into(),
        ),
    );
    parent
}

#[tokio::test]
async fn child_assignment_runs_once_without_human_input_and_persists_outcome() {
    for (events, expected) in [
        (
            vec![],
            RunOutcome::Failed {
                error: "provider stream ended without a terminal event".into(),
                incomplete_response: "".into(),
            },
        ),
        (
            vec![
                ProviderEvent::TextDelta("Unable to solve".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
            RunOutcome::Completed {
                response: "Unable to solve".into(),
            },
        ),
        (
            vec![ProviderEvent::Error(ProviderError::Parse("bad".into()))],
            RunOutcome::Failed {
                error: "Parse error: bad".into(),
                incomplete_response: "".into(),
            },
        ),
        (
            vec![
                ProviderEvent::TextDelta("partial".into()),
                ProviderEvent::Error(ProviderError::Parse("bad".into())),
            ],
            RunOutcome::Failed {
                error: "Parse error: bad".into(),
                incomplete_response: "partial".into(),
            },
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let mut session = Session::default();
        let parent = child_session(&mut session);
        let runtime = LiveSession::start_child(store.clone(), session.clone()).unwrap();
        let flush = runtime.flush_handle();
        let id = session.id();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let provider = Scripted {
            events: Mutex::new(vec![events]),
            prompts: prompts.clone(),
        };
        let (_cmd, rx) = mpsc::unbounded_channel();
        let mode = PromptModeRegistry::built_in().get("code").unwrap().clone();
        let settings = crate::agent::child_settings::ChildSettings {
            call_settings: CallSettings::default(),
            mode,
            instructions: InstructionSet::default(),
            tools: ToolRegistry::default(),
        };
        let final_session = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            child_task(
                rx,
                provider,
                runtime,
                settings,
                ToolLimits::default(),
                crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
                crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                None,
            ),
        )
        .await
        .expect("child should terminate")
        .unwrap();
        assert_eq!(
            final_session.delegation().unwrap().outcome(),
            Some(&expected)
        );
        flush.flush().await.unwrap();
        assert_eq!(
            store
                .read_child(parent, id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome()
                .cloned()
                .as_ref(),
            Some(&expected)
        );
        assert!(
            final_session
                .turns()
                .iter()
                .map(|turn| &**turn)
                .all(|turn| !matches!(turn, Turn::User(_)))
        );
        let prompts = prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].turns().len(), 1);
        assert!(
            matches!(&prompts[0].turns()[0], crate::agent::projection::PromptTurn::User {content} if content.contains("Delegating assistant") && content.contains("@secret.txt"))
        );
        assert!(
            !prompts[0]
                .system_context()
                .rendered()
                .contains("@secret.txt")
        );
    }
}
fn child_settings(tools: ToolRegistry) -> crate::agent::child_settings::ChildSettings {
    crate::agent::child_settings::ChildSettings {
        call_settings: CallSettings::default(),
        mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
        instructions: InstructionSet::default(),
        tools,
    }
}

fn tool_events(name: &str, arguments: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::TextDelta("working".into()),
        ProviderEvent::ToolCallStarted {
            item_id: "tool-1".into(),
            call_id: "call-1".into(),
            name: name.into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "tool-1".into(),
            arguments: arguments.into(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

#[tokio::test]
async fn child_tools_require_approval_then_continue_assignment() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let mut session = Session::default();
    child_session(&mut session);
    let runtime = LiveSession::start_child(store, session.clone()).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let provider = Scripted {
        events: Mutex::new(vec![
            tool_events("shell", r#"{"command":"printf approved > result"}"#),
            vec![
                ProviderEvent::TextDelta("done".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
        ]),
        prompts: prompts.clone(),
    };
    let mut registry = ToolRegistry::default();
    registry
        .register_all(crate::agent::tools::shell_tools(
            dir.path().to_path_buf(),
            std::path::PathBuf::from("/bin/sh"),
        ))
        .unwrap();
    let (commands, rx) = root_channel(runtime.session().id());
    // Attempts to inject a new human turn or widen the launch policy are ignored.
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "injected @secret.txt".into(),
        })
        .unwrap();
    commands
        .send(Action::SetModel("openai/injected-model".parse().unwrap()))
        .unwrap();
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let task = tokio::spawn(child_task(
        rx,
        provider,
        runtime,
        child_settings(registry),
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        None,
    ));
    let snapshot = follower
        .session_until_within(std::time::Duration::from_secs(2), |snapshot| {
            !snapshot.awaiting_approvals().is_empty()
        })
        .await;
    let waiting = snapshot.awaiting_approvals();
    assert!(!dir.path().join("result").exists());
    assert_eq!(waiting.len(), 1);
    commands
        .send(Action::ToolApproval {
            tool_item_id: waiting[0].id(),
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = task.await.unwrap().unwrap();
    assert!(matches!(
        session.delegation().unwrap().outcome().cloned(),
        Some(RunOutcome::Completed { .. })
    ));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("result")).unwrap(),
        "approved"
    );
    assert!(
        session
            .turns()
            .iter()
            .map(|turn| &**turn)
            .all(|turn| matches!(turn, Turn::Assistant(_)))
    );
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].turns().iter().any(|turn| matches!(
        turn,
        crate::agent::projection::PromptTurn::ToolOutput { .. }
    )));
    assert!(!format!("{:?}", prompts[1]).contains("injected"));
}

#[tokio::test]
async fn denying_the_childs_last_waiting_call_continues_the_assignment() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let mut session = Session::default();
    child_session(&mut session);
    let runtime = LiveSession::start_child(store, session.clone()).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let provider = Scripted {
        events: Mutex::new(vec![
            tool_events("shell", r#"{"command":"printf forbidden > result"}"#),
            vec![
                ProviderEvent::TextDelta("done".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
        ]),
        prompts: prompts.clone(),
    };
    let mut registry = ToolRegistry::default();
    registry
        .register_all(crate::agent::tools::shell_tools(
            dir.path().to_path_buf(),
            std::path::PathBuf::from("/bin/sh"),
        ))
        .unwrap();
    let (commands, rx) = root_channel(runtime.session().id());
    let task = tokio::spawn(child_task(
        rx,
        provider,
        runtime,
        child_settings(registry),
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        None,
    ));
    let snapshot = follower
        .session_until_within(std::time::Duration::from_secs(2), |snapshot| {
            !snapshot.awaiting_approvals().is_empty()
        })
        .await;
    let waiting = snapshot.awaiting_approvals();
    commands
        .send(Action::ToolApproval {
            tool_item_id: waiting[0].id(),
            decision: Decision::Deny { note: None },
        })
        .unwrap();
    let session = task.await.unwrap().unwrap();
    assert!(matches!(
        session.delegation().unwrap().outcome().cloned(),
        Some(RunOutcome::Completed { .. })
    ));
    assert!(!dir.path().join("result").exists());
    assert_eq!(prompts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn child_cancellation_drains_committing_tool_before_terminal_outcome() {
    struct CommittingTool {
        definition: crate::tool::ToolDefinition,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait::async_trait]
    impl crate::tool::Tool for CommittingTool {
        fn definition(&self) -> &crate::tool::ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            args: serde_json::Value,
            mut context: crate::tool::ToolContext,
        ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
            context
                .permission(crate::tool::GateRequest::new(args))
                .await?;
            context.cancellation().begin_commit()?;
            self.entered.notify_one();
            self.release.notified().await;
            Ok("durably committed".into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let mut session = Session::default();
    let parent = child_session(&mut session);
    let runtime = LiveSession::start_child(store.clone(), session.clone()).unwrap();
    let flush = runtime.flush_handle();
    let id = session.id();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut registry = ToolRegistry::default();
    registry
        .register_all(vec![Arc::new(CommittingTool {
            definition: crate::tool::ToolDefinition {
                name: "commit".into(),
                description: "test".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: crate::tool::ToolEligibility::AllModes,
                scope: crate::tool::ToolScope::AllSessions,
            },
            entered: entered.clone(),
            release: release.clone(),
        }) as Arc<dyn crate::tool::Tool>])
        .unwrap();
    let provider = Scripted {
        events: Mutex::new(vec![tool_events("commit", "{}")]),
        prompts: Arc::new(Mutex::new(Vec::new())),
    };
    let (commands, rx) = root_channel(runtime.session().id());
    let task = tokio::spawn(child_task(
        rx,
        provider,
        runtime,
        child_settings(registry),
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        None,
    ));
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    commands
        .send(Action::Cancel {
            turn_id: uuid::Uuid::nil(),
        })
        .unwrap();
    assert!(!task.is_finished());
    flush.flush().await.unwrap();
    assert!(
        store
            .read_child(parent, id)
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .outcome()
            .cloned()
            .is_none()
    );
    release.notify_one();
    let session = tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        session.delegation().unwrap().outcome().cloned(),
        Some(RunOutcome::Cancelled {
            incomplete_response: "working".into()
        })
    );
    let Turn::Assistant(turn) = &*session.turns()[0] else {
        panic!("assistant")
    };
    assert!(turn.items().iter().any(|item| matches!(&**item, crate::agent::types::Item::Tool(tool) if tool.status() == ToolItemStatus::Completed)));
}
#[tokio::test]
async fn child_cancel_during_startup_or_stream_is_terminal() {
    struct WaitingProvider {
        started: Arc<tokio::sync::Notify>,
        startup: bool,
    }
    impl Provider for WaitingProvider {
        async fn stream(
            &self,
            _: &crate::provider::types::CallScope,
            _: &crate::agent::projection::PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            if self.startup {
                self.started.notify_one();
                futures::future::pending::<()>().await;
            }
            Box::pin(
                futures::stream::once(futures::future::ready(ProviderEvent::TextDelta(
                    "partial".into(),
                )))
                .chain(futures::stream::pending()),
            )
        }
    }
    for startup in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let mut session = Session::default();
        child_session(&mut session);
        let runtime = LiveSession::start_child(store, session.clone()).unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let (commands, rx) = root_channel(runtime.session().id());
        // Streaming: the test waits for the text to reach the Feed. At startup the provider
        // notifies `started` itself, and no text ever arrives.
        if !startup {
            let mut watch = Follower::attach(runtime.feed_handle());
            let seen_text = started.clone();
            tokio::spawn(async move {
                watch
                    .session_until(|session| {
                        session.turns().iter().rev().find_map(|turn| match &**turn {
                            Turn::Assistant(turn) => Some(turn.response_text()),
                            _ => None,
                        }) == Some("partial".into())
                    })
                    .await;
                seen_text.notify_one();
            });
        }
        let task = tokio::spawn(child_task(
            rx,
            WaitingProvider {
                started: started.clone(),
                startup,
            },
            runtime,
            child_settings(ToolRegistry::default()),
            ToolLimits::default(),
            crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            None,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        commands
            .send(Action::Cancel {
                turn_id: uuid::Uuid::nil(),
            })
            .unwrap();
        let final_session = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            final_session.delegation().unwrap().outcome().cloned(),
            Some(RunOutcome::Cancelled {
                incomplete_response: if startup { "" } else { "partial" }.into()
            })
        );
    }
}

#[tokio::test]
async fn child_tool_budget_overflow_fails_without_follow_up_call() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let mut session = Session::default();
    let parent = child_session(&mut session);
    let runtime = LiveSession::start_child(store.clone(), session.clone()).unwrap();
    let flush = runtime.flush_handle();
    let id = session.id();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut script = tool_events("unavailable", "{}");
    script.insert(
        script.len() - 1,
        ProviderEvent::ToolCallStarted {
            item_id: "tool-2".into(),
            call_id: "call-2".into(),
            name: "unavailable".into(),
        },
    );
    let provider = Scripted {
        events: Mutex::new(vec![script]),
        prompts: prompts.clone(),
    };
    let (_commands, rx) = mpsc::unbounded_channel();
    let final_session = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        child_task(
            rx,
            provider,
            runtime,
            child_settings(ToolRegistry::default()),
            ToolLimits {
                calls_per_turn: NonZeroUsize::new(1).unwrap(),
                ..ToolLimits::default()
            },
            crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            None,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let expected = Some(RunOutcome::Failed {
        error:
            "the turn reached its tool-call limit; raise tools.limits.calls_per_turn to allow more"
                .into(),
        incomplete_response: "working".into(),
    });
    assert_eq!(
        final_session.delegation().unwrap().outcome().cloned(),
        expected
    );
    flush.flush().await.unwrap();
    assert_eq!(
        store
            .read_child(parent, id)
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .outcome()
            .cloned(),
        expected
    );
    assert_eq!(prompts.lock().unwrap().len(), 1);
}

/// A tool-call-limit overflow is a recorded `provider_failure`; delegated settlement reports it
/// as the child's outcome, and the child's record agrees.
#[tokio::test]
async fn tool_call_limit_overflow_settles_the_delegation_as_failed() {
    let hold = Arc::new(HoldTool::new("hold"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let provider = ChannelProvider(calls_tx);
    let limits = ToolLimits {
        calls_per_turn: NonZeroUsize::new(2).unwrap(),
        ..ToolLimits::default()
    };
    let mut harness = LoopHarness::child(
        "inspect",
        provider,
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
        limits,
    );
    let call = tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "hold-item".into(),
        call_id: "hold-call".into(),
        name: "hold".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "hold-item".into(),
        arguments: "{}".into(),
    })
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();

    call.send(ProviderEvent::ToolCallStarted {
        item_id: "b-item".into(),
        call_id: "b-call".into(),
        name: "b".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "c-item".into(),
        call_id: "c-call".into(),
        name: "c".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "b-item".into(),
        arguments: "{}".into(),
    })
    .unwrap();

    call.send(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    })
    .unwrap();
    hold.release.notify_one();

    let final_session = harness.run_ended().await.unwrap();
    let record_outcome = harness
        .record(harness.id)
        .await
        .delegation()
        .unwrap()
        .outcome()
        .cloned()
        .clone();
    assert_eq!(
        final_session.delegation().unwrap().outcome().cloned(),
        record_outcome
    );

    let Some(RunOutcome::Failed { error, .. }) = final_session.delegation().unwrap().outcome()
    else {
        panic!(
            "expected a Failed outcome, got {:?}",
            final_session.delegation().unwrap().outcome().cloned()
        );
    };
    assert_eq!(error, TOOL_CALL_LIMIT_ERROR);
}

/// The same overflow with a message queued behind it: the failure still ends the Assignment, and
/// the message waits for the next one.
#[tokio::test]
async fn a_tool_call_limit_overflow_ends_the_assignment_though_a_message_is_queued() {
    let hold = Arc::new(HoldTool::new("hold"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::child(
        "inspect",
        ChannelProvider(calls_tx),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
        ToolLimits {
            calls_per_turn: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    );
    let call = tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    let mut events = tool_events("hold", "{}");
    let done = events.pop().unwrap();
    events.push(ProviderEvent::ToolCallStarted {
        item_id: "tool-2".into(),
        call_id: "call-2".into(),
        name: "hold".into(),
    });
    for event in events {
        call.send(event).unwrap();
    }
    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    harness.send_command(Command::Deliver(crate::agent::protocol::Message {
        id: uuid::Uuid::new_v4(),
        text: "and then?".into(),
        from: crate::agent::protocol::Sender::Main,
    }));
    harness
        .session_until(|session| session.has_ready_user_turn())
        .await;

    call.send(done).unwrap();
    hold.release.notify_one();
    let ended = harness.run_ended().await.unwrap();

    assert!(matches!(
        ended.delegation().unwrap().outcome(),
        Some(RunOutcome::Failed { error, .. }) if error == TOOL_CALL_LIMIT_ERROR
    ));
    assert!(calls.try_recv().is_err(), "no call answers the message");
    assert!(ended.has_ready_user_turn(), "it waits for the next one");
}

#[test]
fn child_task_receives_reader_but_no_writer() {
    use crate::agent::shell_permissions::{
        LoopRules, PermissionRule, ShellPermissions, ShellRules,
    };

    let rule = PermissionRule::try_from("make *".to_owned()).unwrap();
    let (reader, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let mut session = crate::agent::types::Session::default();
    crate::agent::types::apply_decider(&mut session, |s| s.add_shell_rules(&[rule])).unwrap();
    writer.sync(&session);

    // The shape `child_task` builds from the coordinator's read handle.
    let child = LoopRules::Child(reader.clone(), None);
    let seen = child.reader().expect("a child reads the rules");
    assert_eq!(
        seen.evaluate("make all", DefaultRules::Apply),
        crate::agent::shell_permissions::Verdict::Permitted
    );
    assert!(child.writer().is_none());

    // The root is the only loop given both, and a legacy loop gets neither.
    let root = LoopRules::Root { reader, writer };
    assert!(root.reader().is_some() && root.writer().is_some());
    let none = LoopRules::None;
    assert!(none.reader().is_none() && none.writer().is_none());
}
