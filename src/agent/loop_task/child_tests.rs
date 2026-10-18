use super::harness::{ChannelProvider, HoldTool, LoopHarness};
use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
};
use crate::project::Project;
use crate::provider::types::{ProviderError, StopReason};
use crate::session_store::SessionStore;
use std::num::NonZeroUsize;
use std::sync::Mutex;

struct Scripted {
    events: Mutex<Vec<Vec<ProviderEvent>>>,
    prompts: Arc<Mutex<Vec<crate::agent::projection::PromptProjection>>>,
}
impl Provider for Scripted {
    async fn stream(
        &self,
        _: uuid::Uuid,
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
        let store = SessionStore::new(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let (mut runtime, session_view) =
            LiveSession::start(store.clone(), StartupSessionMode::New).unwrap();
        let flush = runtime.flush_handle();
        let mut session = session_view.observe();
        let parent = child_session(&mut session);
        runtime.persist(&session).unwrap();
        let id = session.id();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let provider = Scripted {
            events: Mutex::new(vec![events]),
            prompts: prompts.clone(),
        };
        let (_cmd, rx) = mpsc::unbounded_channel();
        let (tx, mut events) = mpsc::channel(64);
        let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
        let mode = PromptModeRegistry::built_in().get("code").unwrap().clone();
        let settings = crate::agent::definitions::ChildSettings {
            provider: "test".into(),
            call_settings: CallSettings::default(),
            mode,
            instructions: InstructionSet::default(),
            tools: ToolRegistry::default(),
        };
        let final_session = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            child_task(
                rx,
                tx,
                provider,
                session,
                runtime,
                settings,
                ToolLimits::default(),
                crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
                crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            ),
        )
        .await
        .expect("child should terminate")
        .unwrap();
        drain.await.unwrap();
        assert_eq!(
            final_session.delegation().unwrap().outcome(),
            Some(&expected)
        );
        flush.flush().await;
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
fn child_settings(tools: ToolRegistry) -> crate::agent::definitions::ChildSettings {
    crate::agent::definitions::ChildSettings {
        provider: "test".into(),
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
    let store = SessionStore::new(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let (runtime, session_view) = LiveSession::start(store, StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    child_session(&mut session);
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
            PathBuf::from("/bin/sh"),
        ))
        .unwrap();
    let (commands, rx) = mpsc::unbounded_channel();
    // Attempts to inject a new human turn or widen the launch policy are ignored.
    commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "injected @secret.txt".into(),
        })
        .unwrap();
    commands
        .send(Command::SetModel("injected-model".into()))
        .unwrap();
    commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let (tx, mut events) = mpsc::channel(64);
    let task = tokio::spawn(child_task(
        rx,
        tx,
        provider,
        session,
        runtime,
        child_settings(registry),
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
    ));
    let mut approved = false;
    while let Some(event) = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
        .await
        .unwrap()
    {
        if let AgentEvent::SessionSnapshot(snapshot) = &event
            && !approved
            && let waiting = snapshot.awaiting_approvals()
            && !waiting.is_empty()
        {
            assert!(!dir.path().join("result").exists());
            assert_eq!(waiting.len(), 1);
            commands
                .send(Command::ToolApproval {
                    tool_item_id: waiting[0].id(),
                    decision: Decision::Approve { note: None },
                })
                .unwrap();
            approved = true;
        }
    }
    let session = task.await.unwrap().unwrap();
    assert!(approved);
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
    let store = SessionStore::new(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let (runtime, session_view) = LiveSession::start(store, StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    child_session(&mut session);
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
            PathBuf::from("/bin/sh"),
        ))
        .unwrap();
    let (commands, rx) = mpsc::unbounded_channel();
    let (tx, mut events) = mpsc::channel(64);
    let task = tokio::spawn(child_task(
        rx,
        tx,
        provider,
        session,
        runtime,
        child_settings(registry),
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
    ));
    let mut denied = false;
    while let Some(event) = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
        .await
        .unwrap()
    {
        if let AgentEvent::SessionSnapshot(snapshot) = &event
            && !denied
            && let waiting = snapshot.awaiting_approvals()
            && !waiting.is_empty()
        {
            commands
                .send(Command::ToolApproval {
                    tool_item_id: waiting[0].id(),
                    decision: Decision::Deny { note: None },
                })
                .unwrap();
            denied = true;
        }
    }
    let session = task.await.unwrap().unwrap();
    assert!(denied);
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
            context.cancellation.begin_commit()?;
            self.entered.notify_one();
            self.release.notified().await;
            Ok("durably committed".into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let (runtime, session_view) =
        LiveSession::start(store.clone(), StartupSessionMode::New).unwrap();
    let flush = runtime.flush_handle();
    let mut session = session_view.observe();
    let parent = child_session(&mut session);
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
    let (commands, rx) = mpsc::unbounded_channel();
    let (tx, mut events) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
    let task = tokio::spawn(child_task(
        rx,
        tx,
        provider,
        session,
        runtime,
        child_settings(registry),
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
    ));
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    commands.send(Command::Cancel).unwrap();
    assert!(!task.is_finished());
    flush.flush().await;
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
    drain.await.unwrap();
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
            _: uuid::Uuid,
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
        let store = SessionStore::new(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let (runtime, session_view) = LiveSession::start(store, StartupSessionMode::New).unwrap();
        let mut session = session_view.observe();
        child_session(&mut session);
        let started = Arc::new(tokio::sync::Notify::new());
        let (commands, rx) = mpsc::unbounded_channel();
        let (tx, mut events) = mpsc::channel(64);
        let seen_text = started.clone();
        let drain = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                if let AgentEvent::SessionSnapshot(session) = event
                    && child_response(&session, false) == "partial"
                {
                    seen_text.notify_one();
                }
            }
        });
        let task = tokio::spawn(child_task(
            rx,
            tx,
            WaitingProvider {
                started: started.clone(),
                startup,
            },
            session,
            runtime,
            child_settings(ToolRegistry::default()),
            ToolLimits::default(),
            crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        commands.send(Command::Cancel).unwrap();
        let final_session = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drain.await.unwrap();
        assert_eq!(
            final_session.delegation().unwrap().outcome().cloned(),
            Some(RunOutcome::Cancelled {
                incomplete_response: if startup { "" } else { "partial" }.into()
            })
        );
    }
}

#[tokio::test]
async fn recovered_child_cannot_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let (runtime, session_view) = LiveSession::start(store, StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    child_session(&mut session);
    session
        .settle_delegation(RunOutcome::Interrupted {
            incomplete_response: "old".into(),
        })
        .unwrap();
    let (_commands, rx) = mpsc::unbounded_channel();
    let (tx, _events) = mpsc::channel(64);
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let provider = Scripted {
        events: Mutex::new(Vec::new()),
        prompts: prompts.clone(),
    };
    assert!(
        child_task(
            rx,
            tx,
            provider,
            session,
            runtime,
            child_settings(ToolRegistry::default()),
            ToolLimits::default(),
            crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        )
        .await
        .is_err()
    );
    assert!(prompts.lock().unwrap().is_empty());
}
#[tokio::test]
async fn child_tool_budget_overflow_fails_without_follow_up_call() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        dir.path().to_path_buf(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let (runtime, session_view) =
        LiveSession::start(store.clone(), StartupSessionMode::New).unwrap();
    let flush = runtime.flush_handle();
    let mut session = session_view.observe();
    let parent = child_session(&mut session);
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
    let (tx, mut events) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
    let final_session = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        child_task(
            rx,
            tx,
            provider,
            session,
            runtime,
            child_settings(ToolRegistry::default()),
            ToolLimits {
                calls_per_turn: NonZeroUsize::new(1).unwrap(),
                ..ToolLimits::default()
            },
            crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    drain.await.unwrap();
    let expected = Some(RunOutcome::Failed {
        error: "provider protocol error: provider tool call limit exceeded".into(),
        incomplete_response: "working".into(),
    });
    assert_eq!(
        final_session.delegation().unwrap().outcome().cloned(),
        expected
    );
    flush.flush().await;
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

/// In delegated settlement, a loop error (here: a failed persist) must beat a
/// recorded `provider_failure` (here: the tool-call-limit overflow), because
/// the loop error is what's actually true about how the run ended.
#[cfg(unix)]
#[tokio::test]
async fn loop_error_takes_precedence_over_provider_failure_in_settlement() {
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
    let record_path = harness.child_record_path(harness.id);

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

    // Symlinks are rejected by `SessionStore::write`, so any persist from here
    // on fails until the symlink is removed below.
    std::fs::remove_file(&record_path).unwrap();
    std::os::unix::fs::symlink(record_path.with_file_name("nonexistent.json"), &record_path)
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

    let error = harness
        .events_until(|event| {
            matches!(event, AgentEvent::Error(err) if err.to_string().starts_with("session persistence failed"))
        })
        .await;
    let AgentEvent::Error(loop_error) = error else {
        unreachable!()
    };

    std::fs::remove_file(&record_path).unwrap();
    hold.release.notify_one();

    let final_session = harness.finish().await.unwrap();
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
    assert!(
        error.starts_with("session persistence failed"),
        "loop error must win over the tool-call-limit provider failure, got: {error}"
    );
    assert_ne!(error, TOOL_CALL_LIMIT_ERROR);
    assert_eq!(error, &loop_error.to_string());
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
    writer.replace(ShellRules::default().with_added(&[rule]).unwrap());

    // The shape `child_task` builds from the coordinator's read handle.
    let child = LoopRules::Child(reader.clone());
    let seen = child.reader().expect("a child reads the rules");
    assert_eq!(
        seen.evaluate("make all"),
        crate::agent::shell_permissions::Verdict::Permitted
    );
    assert!(child.writer().is_none());

    // The root is the only loop given both, and a legacy loop gets neither.
    let root = LoopRules::Root { reader, writer };
    assert!(root.reader().is_some() && root.writer().is_some());
    let none = LoopRules::None;
    assert!(none.reader().is_none() && none.writer().is_none());
}
