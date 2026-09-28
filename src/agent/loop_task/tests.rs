use super::*;
use crate::agent::session_runtime::StartupSessionMode;
use crate::project::Project;
use crate::session_store::SessionStore;
use std::num::NonZeroUsize;

#[test]
fn child_response_final_answer_excludes_narration_before_the_last_tool_call() {
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, ToolItem, ToolItemStatus, ToolRecordFormat,
        fixture_tool_result,
    };
    let now = chrono::Utc::now();
    let tool = ToolItem {
        format: ToolRecordFormat::V1,
        canonical_arguments: None,
        approval: None,
        id: uuid::Uuid::new_v4(),
        provider_item_id: None,
        call_id: Some("call-1".into()),
        name: "read".into(),
        status: ToolItemStatus::Completed,
        input: "{}".into(),
        output: Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "file contents".into(),
        )),
        source_sha256: None,
    };
    let turn = AssistantTurn {
        id: uuid::Uuid::new_v4(),
        started_at: now,
        ended_at: Some(now),
        items: vec![
            Item::Response(ResponseItem {
                id: uuid::Uuid::new_v4(),
                text: "Let me check the file.".into(),
            }),
            Item::Tool(tool),
            Item::Response(ResponseItem {
                id: uuid::Uuid::new_v4(),
                text: "Based on that, the answer is 42.".into(),
            }),
        ],
        status: crate::agent::types::TurnStatus::Finalized,
    };
    let session = Session {
        turns: vec![Turn::Assistant(turn)],
        ..Session::default()
    };

    // A completed outcome keeps only the text after the last tool call.
    assert_eq!(
        child_response(&session, true),
        "Based on that, the answer is 42."
    );
    // An incomplete/in-progress snapshot keeps everything, unfiltered.
    assert_eq!(
        child_response(&session, false),
        "Let me check the file.Based on that, the answer is 42."
    );
}

#[test]
fn child_response_falls_back_to_whole_turn_when_nothing_follows_the_last_tool_call() {
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, ToolItem, ToolItemStatus, ToolRecordFormat,
        fixture_tool_result,
    };
    let now = chrono::Utc::now();
    let tool = ToolItem {
        format: ToolRecordFormat::V1,
        canonical_arguments: None,
        approval: None,
        id: uuid::Uuid::new_v4(),
        provider_item_id: None,
        call_id: Some("call-1".into()),
        name: "read".into(),
        status: ToolItemStatus::Completed,
        input: "{}".into(),
        output: Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "file contents".into(),
        )),
        source_sha256: None,
    };
    let turn = AssistantTurn {
        id: uuid::Uuid::new_v4(),
        started_at: now,
        ended_at: Some(now),
        items: vec![
            Item::Response(ResponseItem {
                id: uuid::Uuid::new_v4(),
                text: "Let me check the file.".into(),
            }),
            Item::Tool(tool),
        ],
        status: crate::agent::types::TurnStatus::Finalized,
    };
    let session = Session {
        turns: vec![Turn::Assistant(turn)],
        ..Session::default()
    };

    assert_eq!(child_response(&session, true), "Let me check the file.");
}

/// Table test for `settle_outcome`'s precedence: (loop error OR drain error)
/// beats `provider_failure`, which beats `completed`, which beats the
/// `Cancelled` default.
#[test]
fn settle_outcome_precedence_table() {
    fn err(message: &str) -> AgentError {
        AgentError::Other(message.to_string())
    }

    struct Case {
        name: &'static str,
        failure: Option<AgentError>,
        provider_failure: Option<String>,
        completed: bool,
        expected: crate::agent::types::RunOutcome,
    }
    let cases = vec![
        Case {
            name: "loop/drain error wins over provider_failure and completed",
            failure: Some(err("loop failed")),
            provider_failure: Some("provider failed".into()),
            completed: true,
            expected: crate::agent::types::RunOutcome::Failed {
                error: "loop failed".into(),
                incomplete_response: "resp".into(),
            },
        },
        Case {
            name: "provider_failure wins over completed when there is no loop/drain error",
            failure: None,
            provider_failure: Some("provider failed".into()),
            completed: true,
            expected: crate::agent::types::RunOutcome::Failed {
                error: "provider failed".into(),
                incomplete_response: "resp".into(),
            },
        },
        Case {
            name: "completed with no errors is Completed",
            failure: None,
            provider_failure: None,
            completed: true,
            expected: crate::agent::types::RunOutcome::Completed {
                response: "resp".into(),
            },
        },
        Case {
            name: "not completed with no errors is Cancelled",
            failure: None,
            provider_failure: None,
            completed: false,
            expected: crate::agent::types::RunOutcome::Cancelled {
                incomplete_response: "resp".into(),
            },
        },
    ];
    for case in cases {
        let outcome = settle_outcome(
            case.failure.as_ref(),
            case.provider_failure.clone(),
            case.completed,
            "resp".into(),
        );
        assert_eq!(outcome, case.expected, "case: {}", case.name);
    }
}

/// `launch_context_stale` is the pure gate behind "rebuild and refresh the
/// child launch context only when something it depends on actually changed"
/// (see `run_agent_loop`'s use of it). Exercising it directly, rather than
/// only by counting refreshes through a full loop run, is what lets
/// `RootSubagents` drop its `#[cfg(test)]` `refresh_calls` counter: the
/// skip-when-unchanged guarantee lives here, deterministically, instead of
/// behind an internal call counter.
#[test]
fn launch_context_stale_first_call_and_on_any_generation_change() {
    let session = uuid::Uuid::new_v4();
    let other_session = uuid::Uuid::new_v4();
    let base: LaunchGeneration = (session, "model-a".into(), "mode-a".into(), 0);

    assert!(
        launch_context_stale(None, &base),
        "the first call always refreshes"
    );
    assert!(
        !launch_context_stale(Some(&base), &base),
        "an unchanged generation must not refresh"
    );
    assert!(launch_context_stale(
        Some(&base),
        &(other_session, "model-a".into(), "mode-a".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(session, "model-b".into(), "mode-a".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(session, "model-a".into(), "mode-b".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(session, "model-a".into(), "mode-a".into(), 1)
    ));
}

#[tokio::test]
async fn skill_preparation_checkpoints_success_rejection_and_cancellation() {
    for outcome in ["success", "missing", "cancel"] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let package = workspace.path().join(".agents/skills/review");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: review\ndescription: Review\n---\nFull instructions",
        )
        .unwrap();
        let limits = ToolLimits::default();
        let catalog = crate::skills::SkillCatalog::discover(None, workspace.path(), None, &limits);
        let mut registry = crate::agent::projection::test_registry_at(workspace.path());
        registry
            .register(std::sync::Arc::new(crate::tool::SkillTool::new(
                std::sync::Arc::new(catalog),
                &limits,
            )))
            .unwrap();
        if outcome == "missing" {
            std::fs::remove_file(package.join("SKILL.md")).unwrap();
        }
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let text = "/review plain arguments";
        let message = UserMessage::with_skill(
            text,
            crate::agent::types::SkillRequest {
                name: "review".into(),
                arguments: "plain arguments".into(),
            },
        );
        // Activation of a never-submitted request follows the same preparation path.
        session.create_pending_user_turn(message);
        runtime.persist(&session).unwrap();
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(session.id())).unwrap();
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        prepare_activated_session(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &registry,
            &limits,
            &mut allow,
        )
        .await
        .unwrap();
        assert!(!allow);
        assert!(!session.has_ready_user_turn());
        if outcome == "cancel" {
            scheduler.cancel();
        }
        while !scheduler.is_idle() {
            let event = scheduler.next_event().await;
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        }
        if outcome == "cancel" {
            restore_cancelled_materialization(&mut session, &mut runtime, &tx, &mut coordinator)
                .await
                .unwrap();
        }
        let persisted = store.read(session.id()).unwrap().session;
        if outcome == "success" {
            assert!(allow);
            assert!(persisted.has_ready_user_turn());
            let Turn::User(user) = &persisted.turns()[0] else {
                panic!("user")
            };
            assert_eq!(user.tool_items()[0].name(), "skill");
            assert_eq!(user.tool_items()[0].output(), Some("Full instructions"));
        } else {
            assert!(!persisted.has_ready_user_turn());
            assert!(persisted.turns().is_empty());
            assert_eq!(persisted.pending_restorations()[0].items, [text]);
        }
    }
}

#[test]
fn skill_steering_invalidates_ready_before_checkpoint() {
    let mut session = Session::new();
    let id = session.create_pending_user_turn(UserMessage::new("first"));
    session.mark_user_turn_ready(id).unwrap();
    append_pending_user_turn(
        None,
        &mut session,
        UserMessage::with_skill(
            "/review",
            crate::agent::types::SkillRequest {
                name: "review".into(),
                arguments: String::new(),
            },
        ),
    )
    .unwrap();
    assert!(
        !session.has_ready_user_turn(),
        "skill-only steering must prepare before inference"
    );
}

fn todo_snapshot(content: &str, status: &str) -> serde_json::Value {
    serde_json::json!({"todos": [{"content": content, "status": status}]})
}

fn todo_success(data: serde_json::Value) -> crate::tool::ToolResult {
    crate::tool::ToolResult::from_execution(
        Ok(crate::tool::ToolOutput {
            text: "Checklist updated.".into(),
            data: Some(Box::new(data)),
            ..crate::tool::ToolOutput::default()
        }),
        true,
    )
}

fn running_todo(session: &mut Session, call: &str) -> ItemId {
    if !session.resume_assistant_continuation() && !session.has_active_assistant_turn() {
        session.start_assistant_turn();
    }
    let id = session
        .append_provider_tool_call(call, call, "todo", r#"{"todos":[]}"#)
        .unwrap();
    session
        .prepare_provider_tool(
            id,
            crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
        )
        .unwrap();
    session.start_provider_tool_item(id).unwrap();
    session.await_tool_response();
    id
}

async fn finish_todo(
    session: &mut Session,
    runtime: &mut SessionRuntime,
    tx: &mpsc::Sender<AgentEvent>,
    allow: &mut bool,
    id: ItemId,
    result: crate::tool::ToolResult,
) -> Result<bool, AgentError> {
    handle_scheduler_event(
        session,
        runtime,
        tx,
        &mut Scheduler::new(),
        &mut None,
        allow,
        Some(SchedulerEvent::Finished {
            sequence: 0,
            item_id: id,
            result,
            work: crate::tool::SchedulerWork::ProviderTool,
        }),
        true,
    )
    .await
}

#[tokio::test]
async fn todo_settlement_persists_before_snapshot_and_ignores_duplicate_completion() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    let id = running_todo(&mut session, "first");
    let expected = todo_snapshot("Keep the complete text", "in_progress");
    let mut allow = false;
    finish_todo(
        &mut session,
        &mut runtime,
        &tx,
        &mut allow,
        id,
        todo_success(expected.clone()),
    )
    .await
    .unwrap();
    assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
    let stored = store.read(session.id()).unwrap().session;
    assert_eq!(stored.todos(), session.todos());
    assert_eq!(
        stored.provider_tool_item(id).unwrap().result(),
        session.provider_tool_item(id).unwrap().result()
    );
    let AgentEvent::SessionSnapshot(published) = rx.try_recv().unwrap() else {
        panic!("expected snapshot")
    };
    assert_eq!(published.todos(), stored.todos());
    assert!(allow);
    let before = session.clone();
    finish_todo(
        &mut session,
        &mut runtime,
        &tx,
        &mut allow,
        id,
        todo_success(todo_snapshot("duplicate", "done")),
    )
    .await
    .unwrap();
    assert_eq!(session, before);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn todo_settlement_retries_save_before_updating_live_state_and_continuation() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    session.todos =
        serde_json::from_value(todo_snapshot("previous", "todo")["todos"].clone()).unwrap();
    let id = running_todo(&mut session, "failure");
    runtime.persist(&session).unwrap();
    let path = store.session_path(session.id());
    let directory = path.parent().unwrap();
    std::fs::rename(directory, directory.with_extension("backup")).unwrap();
    std::fs::write(directory, "block persistence").unwrap();
    let before = session.clone();
    let (tx, mut rx) = mpsc::channel(16);
    let mut allow = false;
    {
        let completion = finish_todo(
            &mut session,
            &mut runtime,
            &tx,
            &mut allow,
            id,
            todo_success(todo_snapshot("new", "done")),
        );
        tokio::pin!(completion);
        tokio::select! {
            result = &mut completion => panic!("save failure must stay pending: {result:?}"),
            event = rx.recv() => assert!(matches!(event, Some(AgentEvent::Error(_)))),
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut completion)
                .await
                .is_err()
        );
    }
    assert_eq!(session, before);
    assert!(!allow);
    assert!(rx.try_recv().is_err());

    let completion = finish_todo(
        &mut session,
        &mut runtime,
        &tx,
        &mut allow,
        id,
        todo_success(todo_snapshot("new", "done")),
    );
    let repair = async {
        assert!(matches!(rx.recv().await, Some(AgentEvent::Error(_))));
        assert!(rx.try_recv().is_err(), "no snapshot before persistence");
        std::fs::remove_file(directory).unwrap();
        std::fs::rename(directory.with_extension("backup"), directory).unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(completion, repair)
    })
    .await
    .unwrap();
    result.unwrap();
    assert!(allow);
    assert_eq!(
        serde_json::json!(session.todos()),
        todo_snapshot("new", "done")["todos"]
    );
    assert_eq!(store.read(session.id()).unwrap().session, session);
    assert!(matches!(rx.try_recv(), Ok(AgentEvent::SessionSnapshot(saved)) if saved == session));
}

#[tokio::test]
async fn todo_settlement_validates_success_and_preserves_state_for_other_outcomes() {
    use crate::tool::{ToolError, ToolResult};
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();
    session.todos =
        serde_json::from_value(todo_snapshot("previous", "todo")["todos"].clone()).unwrap();
    let before = session.todos.clone();
    let (tx, _rx) = mpsc::channel(32);
    let cases = [
        todo_success(serde_json::json!({"todos": [{"content": " ", "status": "todo"}]})),
        todo_success(serde_json::json!({"todos": [], "extra": true})),
        ToolResult::from_execution(Ok("missing snapshot".into()), true),
        ToolResult::from_execution(Err(ToolError::failure("test_failure", "failed")), true),
        ToolResult::from_execution(Err(ToolError::cancelled()), false),
        ToolResult::from_execution(
            Err(ToolError::interrupted(crate::tool::ToolOutput {
                data: Some(Box::new(todo_snapshot("partial", "done"))),
                ..Default::default()
            })),
            true,
        ),
    ];
    for (index, result) in cases.into_iter().enumerate() {
        let id = running_todo(&mut session, &format!("call_{index}"));
        if result.status == crate::tool::ToolStatus::Cancelled {
            // Cancellation before admission has a pending Tool Item.
            for turn in &mut session.turns {
                if let Turn::Assistant(assistant) = turn {
                    for item in &mut assistant.items {
                        if let crate::agent::types::Item::Tool(tool) = item
                            && tool.id == id
                        {
                            tool.status = ToolItemStatus::Pending;
                        }
                    }
                }
            }
        }
        finish_todo(&mut session, &mut runtime, &tx, &mut false, id, result)
            .await
            .unwrap();
        assert_eq!(session.todos, before);
        if index < 3 {
            assert_eq!(
                session
                    .provider_tool_item(id)
                    .unwrap()
                    .result()
                    .unwrap()
                    .code
                    .as_deref(),
                Some("protocol_error")
            );
        }
    }
}

#[tokio::test]
async fn todo_last_successful_settlement_wins_and_replacement_can_reopen_reorder_or_clear() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let first = running_todo(&mut session, "first");
    let second = running_todo(&mut session, "second");
    let (tx, _rx) = mpsc::channel(32);
    let newer_call = todo_snapshot("second call settled first", "done");
    finish_todo(
        &mut session,
        &mut runtime,
        &tx,
        &mut false,
        second,
        todo_success(newer_call.clone()),
    )
    .await
    .unwrap();
    let older_call = serde_json::json!({"todos": [
        {"content": "B", "status": "done"}, {"content": "A", "status": "done"}
    ]});
    finish_todo(
        &mut session,
        &mut runtime,
        &tx,
        &mut false,
        first,
        todo_success(older_call.clone()),
    )
    .await
    .unwrap();
    assert_eq!(serde_json::json!(session.todos()), older_call["todos"]);
    assert_eq!(
        session
            .provider_tool_item(second)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_deref(),
        Some(&newer_call)
    );
    for (index, snapshot) in [
        serde_json::json!({"todos": [{"content": "A", "status": "in_progress"}, {"content": "B", "status": "todo"}]}),
        serde_json::json!({"todos": []}),
    ].into_iter().enumerate() {
        let id = running_todo(&mut session, &format!("replace_{index}"));
        finish_todo(&mut session, &mut runtime, &tx, &mut false, id, todo_success(snapshot.clone())).await.unwrap();
        assert_eq!(serde_json::json!(session.todos()), snapshot["todos"]);
        assert_eq!(store.read(session.id()).unwrap().session.todos(), session.todos());
    }
}

#[tokio::test]
async fn todo_completed_result_survives_cancellation_and_new_session_draining() {
    use crate::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
    struct NotifyingTodo {
        tool: crate::agent::tools::todo::TodoTool,
        completed: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }
    #[async_trait::async_trait]
    impl Tool for NotifyingTodo {
        fn definition(&self) -> &ToolDefinition {
            self.tool.definition()
        }
        async fn execute(
            &self,
            arguments: serde_json::Value,
            context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let result = self.tool.execute(arguments, context).await;
            self.completed
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            result
        }
    }
    for new_session in [false, true] {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let original_id = session.id();
        let id = running_todo(&mut session, "drained");
        // The scheduler must perform the pending -> running transition itself.
        let Turn::Assistant(assistant) = &mut session.turns[0] else {
            unreachable!()
        };
        let crate::agent::types::Item::Tool(item) = &mut assistant.items[0] else {
            unreachable!()
        };
        item.status = ToolItemStatus::Pending;
        item.canonical_arguments = None;
        let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
        let expected = todo_snapshot("completed before interruption", "done");
        let mut scheduler = Scheduler::new();
        scheduler.admit(ToolInvocation::registered(
            0,
            id,
            Arc::new(NotifyingTodo {
                tool: Default::default(),
                completed: std::sync::Mutex::new(Some(completed_tx)),
            }),
            expected.clone(),
        ));
        let (tx, _rx) = mpsc::channel(32);
        let mut allow = false;
        for _ in 0..2 {
            let event = scheduler.next_event().await;
            assert!(matches!(
                event,
                Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Started { .. })
            ));
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut None,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        }
        // Completion is ready, but the Agent has not consumed its terminal event.
        completed_rx.await.unwrap();
        cancel_and_drain_scheduler(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut None,
            &mut allow,
        )
        .await
        .unwrap();
        if new_session {
            session = runtime.begin_new_session(CallSettings::default());
            assert!(session.todos().is_empty());
        } else {
            assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
        }
        let stored = store.read(original_id).unwrap().session;
        assert_eq!(serde_json::json!(stored.todos()), expected["todos"]);
        assert_eq!(stored.tool_item_status(id), Some(ToolItemStatus::Completed));
    }
}

#[test]
fn todo_recovery_keeps_current_state_without_replaying_unfinished_calls() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    session.todos =
        serde_json::from_value(todo_snapshot("saved", "in_progress")["todos"].clone()).unwrap();
    let id = running_todo(&mut session, "unfinished");
    runtime.persist(&session).unwrap();
    let (_, recovered) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    assert_eq!(recovered.todos(), session.todos());
    assert_eq!(
        recovered.tool_item_status(id),
        Some(ToolItemStatus::Interrupted)
    );
}

#[test]
fn scoped_commands_cannot_retarget_root_or_nest_envelopes() {
    let root = uuid::Uuid::new_v4();
    assert_eq!(
        root_scoped_command(root, root, Command::Cancel),
        Some(Command::Cancel)
    );
    assert_eq!(
        root_scoped_command(root, uuid::Uuid::new_v4(), Command::Cancel),
        None
    );
    assert_eq!(root_scoped_command(root, root, Command::NewSession), None);
    assert_eq!(
        root_scoped_command(
            root,
            root,
            Command::SessionCommand {
                session_id: root,
                command: Box::new(Command::Cancel),
            }
        ),
        None
    );
}

#[test]
fn checkpointed_append_cannot_recover_as_ready_before_reading_new_reference() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let turn_id = session.create_pending_user_turn(UserMessage::new("first"));
    session.mark_user_turn_ready(turn_id).unwrap();
    append_pending_user_turn(None, &mut session, UserMessage::new("also @missing.txt")).unwrap();
    runtime.persist(&session).unwrap();

    let (_, recovered) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    assert!(
        !recovered.has_ready_user_turn(),
        "unread references must not be provider eligible"
    );
}

#[tokio::test]
async fn completed_outcomes_retry_checkpoint_without_losing_results() {
    for user_owned in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("context.txt"), "original").unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let registry = crate::agent::projection::test_registry_at(workspace.path());
        let (tx, mut rx) = mpsc::channel(64);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow = false;
        if user_owned {
            enqueue_user_message(
                None,
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &registry,
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("read @context.txt"),
            )
            .await
            .unwrap();
        } else {
            session.start_assistant_turn();
            let arguments = serde_json::json!({"path":"context.txt"});
            let id = session
                .append_provider_tool_call("p", "c", "read", arguments.to_string())
                .unwrap();
            scheduler.admit(ToolInvocation::registered(
                0,
                id,
                registry.lookup("read", &arguments, "code").unwrap(),
                arguments,
            ));
        }
        let finished = loop {
            let event = scheduler.next_event().await;
            if matches!(event, Some(SchedulerEvent::Finished { .. })) {
                break event;
            }
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        };
        let expected = match &finished {
            Some(SchedulerEvent::Finished { result, .. }) => result.clone(),
            _ => unreachable!(),
        };
        while rx.try_recv().is_ok() {}
        let session_id = session.id();
        let directory = store
            .session_path(session_id)
            .parent()
            .unwrap()
            .to_path_buf();
        let backup = directory.with_extension("backup");
        std::fs::rename(&directory, &backup).unwrap();
        std::fs::write(&directory, "block checkpoint").unwrap();
        let handle = tokio::spawn(async move {
            let result = handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &mut allow,
                finished,
                true,
            )
            .await;
            (result, session)
        });
        assert!(matches!(rx.recv().await, Some(AgentEvent::Error(_))));
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let retained = !handle.is_finished();
        assert!(
            rx.try_recv().is_err(),
            "no repeated errors or success snapshot before commit"
        );
        // A retry must save the captured result, never execute the read again.
        std::fs::write(workspace.path().join("context.txt"), "changed").unwrap();
        std::fs::remove_file(&directory).unwrap();
        std::fs::rename(&backup, &directory).unwrap();
        let (result, session) = tokio::time::timeout(std::time::Duration::from_secs(3), handle)
            .await
            .unwrap()
            .unwrap();
        assert!(retained, "completion was discarded on checkpoint failure");
        result.unwrap();
        let stored = store.read(session_id).unwrap().session;
        assert_eq!(stored.turns(), session.turns());
        let actual = match &stored.turns()[0] {
            Turn::User(user) => user.tool_items()[0].result().unwrap(),
            Turn::Assistant(assistant) => assistant
                .items
                .iter()
                .find_map(|item| match item {
                    crate::agent::types::Item::Tool(tool) => tool.result(),
                    _ => None,
                })
                .unwrap(),
            _ => unreachable!(),
        };
        assert_eq!(actual, &expected);
    }
}

#[tokio::test]
async fn failed_running_checkpoint_never_releases_the_registered_execution_gate() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().into(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    session.start_assistant_turn();
    let arguments = serde_json::json!({"path":"marker", "content":"executed"});
    let id = session
        .append_provider_tool_call("p", "c", "write", arguments.to_string())
        .unwrap();
    let registry = crate::agent::projection::test_registry_at(workspace.path());
    let mut scheduler = Scheduler::new();
    scheduler.admit(ToolInvocation::registered(
        0,
        id,
        registry.lookup("write", &arguments, "code").unwrap(),
        arguments,
    ));
    let (tx, _rx) = mpsc::channel(64);
    let mut materialization = None;
    let mut allow = false;
    let prepared = scheduler.next_event().await;
    assert!(matches!(prepared, Some(SchedulerEvent::Prepared { .. })));
    handle_scheduler_event(
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut materialization,
        &mut allow,
        prepared,
        true,
    )
    .await
    .unwrap();
    let started = scheduler.next_event().await;
    assert!(matches!(started, Some(SchedulerEvent::Started { .. })));
    let directory = store
        .session_path(session.id())
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = directory.with_extension("backup");
    std::fs::rename(&directory, &backup).unwrap();
    std::fs::write(&directory, "block checkpoint").unwrap();
    assert!(
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut materialization,
            &mut allow,
            started,
            true
        )
        .await
        .is_err()
    );
    scheduler.cancel();
    while let Some(event) = scheduler.next_event().await {
        if let SchedulerEvent::Finished { result, .. } = event {
            assert_eq!(result.status, crate::tool::ToolStatus::Cancelled);
        }
    }
    assert!(!workspace.path().join("marker").exists());
    std::fs::remove_file(&directory).unwrap();
    std::fs::rename(&backup, &directory).unwrap();
    assert_eq!(
        store
            .read(session.id())
            .unwrap()
            .session
            .tool_item_status(id),
        Some(ToolItemStatus::Pending)
    );
}

#[tokio::test]
async fn agent_mentions_enqueue_without_materialization_and_force_colliding_file_reads() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("general"), "file contents").unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();
    let (tx, _rx) = mpsc::channel(128);
    let mut scheduler = Scheduler::new();
    let mut coordinator = None;
    let mut allow = false;
    let catalog = AgentCatalog::default();
    let registry = crate::agent::projection::test_registry_at(workspace.path());
    enqueue_user_message(
        Some(&catalog),
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut coordinator,
        &registry,
        &ToolLimits::default(),
        &mut allow,
        uuid::Uuid::new_v4(),
        UserMessage::new("Ask @general to inspect this"),
    )
    .await
    .unwrap();
    assert!(
        coordinator.is_none(),
        "agent-only text must not enter file materialization"
    );
    assert!(scheduler.is_idle());
    let Turn::User(user) = &session.turns()[0] else {
        unreachable!()
    };
    assert_eq!(user.items[0].text, "Ask @general to inspect this");
    assert_eq!(user.status(), UserTurnStatus::Ready);
    enqueue_user_message(
        Some(&catalog),
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut coordinator,
        &registry,
        &ToolLimits::default(),
        &mut allow,
        uuid::Uuid::new_v4(),
        UserMessage::new("also @./general"),
    )
    .await
    .unwrap();
    assert!(
        !scheduler.is_idle(),
        "explicit ./ must still schedule the colliding file"
    );
}

#[tokio::test]
async fn activated_pending_references_keep_accumulating_while_reads_are_running() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("first.txt"), "first").unwrap();
    std::fs::write(workspace.path().join("second.txt"), "second").unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let turn_id = session.create_pending_user_turn(UserMessage::new("@first.txt"));
    runtime.persist(&session).unwrap();
    let (mut runtime, mut session) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    assert_eq!(session.open_accumulation_turn_id(), None);
    let (tx, _rx) = mpsc::channel(128);
    let mut scheduler = Scheduler::new();
    let mut coordinator = None;
    let mut allow = false;
    prepare_activated_session(
        None,
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut coordinator,
        &crate::agent::projection::test_registry_at(workspace.path()),
        &ToolLimits::default(),
        &mut allow,
    )
    .await
    .unwrap();
    // Start the recovered read, but enqueue more input before consuming completion.
    let event = scheduler.next_event().await;
    handle_scheduler_event(
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut coordinator,
        &mut allow,
        event,
        true,
    )
    .await
    .unwrap();
    enqueue_user_message(
        None,
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut coordinator,
        &crate::agent::projection::test_registry_at(workspace.path()),
        &ToolLimits::default(),
        &mut allow,
        uuid::Uuid::new_v4(),
        UserMessage::new("also @second.txt"),
    )
    .await
    .unwrap();
    while !scheduler.is_idle() {
        let event = scheduler.next_event().await;
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &mut allow,
            event,
            true,
        )
        .await
        .unwrap();
    }
    assert_eq!(session.turns().len(), 1);
    let Turn::User(user) = &session.turns()[0] else {
        unreachable!()
    };
    assert_eq!(user.id, turn_id);
    assert_eq!(user.status(), UserTurnStatus::Ready);
    assert_eq!(user.items.len(), 2);
    assert_eq!(user.tool_items().len(), 2);
    assert!(session.validate().is_ok());
}

#[tokio::test]
async fn file_hashes_round_trip_and_deduplicate_actual_reads_across_turns() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let (tx, _rx) = mpsc::channel(128);
    let mut scheduler = Scheduler::new();
    let mut coordinator = None;
    let mut allow = false;
    for (text, expected_outputs) in [("first", 1), ("first", 1), ("second", 2), ("first", 3)] {
        std::fs::write(workspace.path().join("context.txt"), text).unwrap();
        enqueue_user_message(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("read @context.txt @./context.txt"),
        )
        .await
        .unwrap();
        while !scheduler.is_idle() {
            let event = scheduler.next_event().await;
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        }
        let batch = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&batch).unwrap();
        let Turn::User(user) = session.turns().last().unwrap() else {
            panic!("missing user turn")
        };
        assert_eq!(user.tool_items().len(), 1);
        use sha2::Digest;
        assert_eq!(
            user.tool_items()[0].source_sha256,
            Some(format!("{:x}", sha2::Sha256::digest(text.as_bytes())))
        );
        let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
        assert_eq!(
            prompt
                .iter()
                .filter(|turn| matches!(
                    turn,
                    crate::agent::projection::PromptTurn::ToolOutput { .. }
                ))
                .count(),
            expected_outputs
        );
        runtime.persist(&session).unwrap();
    }
    std::fs::write(
        workspace.path().join("context.txt"),
        "changed after all submissions",
    )
    .unwrap();
    let (_, replay) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    assert_eq!(
        crate::agent::projection::prompt_turns_for_pending_call(&session),
        crate::agent::projection::prompt_turns_for_pending_call(&replay)
    );
}

#[tokio::test]
async fn rejected_text_survives_receiver_closure_after_acceptance() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let (tx, mut rx) = mpsc::channel(1);
    let mut scheduler = Scheduler::new();
    let mut coordinator = None;
    let mut allow = false;
    let limits = ToolLimits::default();
    let registry = crate::agent::projection::test_registry_at(workspace.path());
    let submission = enqueue_user_message(
        None,
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut coordinator,
        &registry,
        &limits,
        &mut allow,
        uuid::Uuid::new_v4(),
        UserMessage::new("keep @../invalid.txt"),
    );
    let (result, ()) = tokio::join!(submission, async move {
        assert!(matches!(
            rx.recv().await,
            Some(AgentEvent::SubmissionAccepted { .. })
        ));
        drop(rx);
    });
    assert!(!result.unwrap());
    assert!(session.turns().is_empty());
    let (_, recovered) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    assert_eq!(
        recovered.pending_restorations()[0].items,
        ["keep @../invalid.txt"]
    );
}

#[tokio::test]
async fn oversized_input_is_rejected_without_mutation_and_agent_can_continue() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    runtime.persist(&session).unwrap();
    let before = serde_json::to_value(&session).unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    let mut scheduler = Scheduler::new();
    let mut coordinator = None;
    let mut allow = false;
    let registry = crate::agent::projection::test_registry_at(workspace.path());
    for count in [32_001, 32_000] {
        let id = uuid::Uuid::new_v4();
        assert!(
            enqueue_user_message(
                None,
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &registry,
                &ToolLimits::default(),
                &mut allow,
                id,
                UserMessage::new("é".repeat(count))
            )
            .await
            .unwrap()
        );
        let event = rx.recv().await.unwrap();
        if count > 32_000 {
            assert!(
                matches!(event, AgentEvent::SubmissionFailed { submission_id, .. } if submission_id == id)
            );
            assert_eq!(serde_json::to_value(&session).unwrap(), before);
            assert!(rx.try_recv().is_err());
            assert!(store.read(session.id()).unwrap().session.turns().is_empty());
        } else {
            assert!(
                matches!(event, AgentEvent::SubmissionAccepted { submission_id } if submission_id == id)
            );
            assert_eq!(session.turns().len(), 1);
        }
    }
}

#[tokio::test]
async fn accepted_stream_failure_preserves_next_turn_reads_for_submission() {
    for event in [
        None,
        Some(ProviderEvent::Error(
            crate::provider::types::ProviderError::Network {
                message: "connection lost".into(),
                retryable: true,
            },
        )),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("next.txt"), "next context").unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(first).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
        session.start_assistant_turn();
        session.append_response_text("partial response");
        let shell_id = session
            .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session
            .prepare_provider_tool(
                shell_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(shell_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        let (tx, _rx) = mpsc::channel(64);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow = false;
        enqueue_user_message(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut materialization,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("next @next.txt"),
        )
        .await
        .unwrap();
        // The queued Started event has not been acknowledged: failure deterministically
        // occurs before any file read executes, without timing sleeps.
        let mut calls = ToolCallAssembly::new(
            Arc::new(crate::agent::projection::test_registry()),
            vec!["read".into()],
            ToolLimits::default(),
            0,
        );
        let mut interrupt_after = false;
        handle_stream_event(
            &mut session,
            &mut runtime,
            event,
            &tx,
            &mut allow,
            &mut calls,
            &mut scheduler,
            &mut materialization,
            &mut interrupt_after,
        )
        .await
        .unwrap();
        assert_eq!(
            session.tool_item_status(shell_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert!(matches!(
            session
                .provider_tool_item(shell_id)
                .unwrap()
                .result()
                .unwrap()
                .status,
            crate::tool::ToolStatus::Cancelled
        ));
        assert!(
            materialization.is_some(),
            "provider failure must not detach user preparation"
        );
        while !scheduler.is_idle() {
            let event = scheduler.next_event().await;
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        }
        assert!(allow && can_start_provider_call(&session));
        assert!(
            matches!(&session.turns()[1], Turn::Assistant(turn) if turn.status() == crate::agent::types::TurnStatus::Interrupted)
        );
        let batch = session.select_ready_user_turns();
        assert_eq!(batch.len(), 1);
        let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
        assert!(prompt.iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::ToolOutput {output, ..} if output.contains("next context"))));
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .turns()
                .last()
                .and_then(|turn| match turn {
                    Turn::User(user) => Some(user.status()),
                    _ => None,
                }),
            Some(UserTurnStatus::Ready)
        );
    }
}

#[tokio::test]
async fn drained_materialization_ignores_late_success_and_preserves_durable_text() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let (event_tx, _event_rx) = mpsc::channel(64);
    let mut scheduler = Scheduler::new();
    let mut materialization = None;
    let mut allow_startup = false;
    enqueue_user_message(
        None,
        &mut session,
        &mut runtime,
        &event_tx,
        &mut scheduler,
        &mut materialization,
        &crate::agent::projection::test_registry_at(workspace.path()),
        &ToolLimits::default(),
        &mut allow_startup,
        uuid::Uuid::new_v4(),
        UserMessage::new("read @context.txt"),
    )
    .await
    .unwrap();
    let Some(SchedulerEvent::Started { item_id, .. }) = (loop {
        let event = scheduler.next_event().await;
        if !matches!(event, Some(SchedulerEvent::Prepared { .. })) {
            break event;
        }
    }) else {
        panic!("expected read start")
    };
    assert!(scheduler.acknowledge_started(item_id));
    let late_success = scheduler.next_event().await;
    assert!(matches!(
        &late_success,
        Some(SchedulerEvent::Finished {
            result: crate::tool::ToolResult {
                status: crate::tool::ToolStatus::Completed,
                ..
            },
            ..
        })
    ));
    cancel_and_drain_scheduler(
        &mut session,
        &mut runtime,
        &event_tx,
        &mut scheduler,
        &mut materialization,
        &mut allow_startup,
    )
    .await
    .unwrap();
    handle_scheduler_event(
        &mut session,
        &mut runtime,
        &event_tx,
        &mut scheduler,
        &mut materialization,
        &mut allow_startup,
        late_success,
        true,
    )
    .await
    .unwrap();
    let Turn::User(user) = &session.turns()[0] else {
        panic!("expected user")
    };
    assert_eq!(user.status(), UserTurnStatus::Materializing);
    assert!(user.tool_items().is_empty());
    assert_eq!(
        store.read(session.id()).unwrap().session.turns(),
        session.turns()
    );
}
fn shell_assembly(allowed_tool_names: Vec<String>, limits: ToolLimits) -> ToolCallAssembly {
    ToolCallAssembly::new(
        Arc::new(crate::agent::projection::test_registry()),
        allowed_tool_names,
        limits,
        0,
    )
}

fn shell_error(session: &Session, item_id: ItemId) -> serde_json::Value {
    serde_json::to_value(
        session
            .provider_tool_item(item_id)
            .unwrap()
            .result()
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn correlated_shell_protocol_failures_persist_structured_errors() {
    let mut session = Session::default();
    session.start_assistant_turn();
    let mut assembly = shell_assembly(vec!["shell".to_string()], ToolLimits::default());

    assembly
        .start(
            &mut session,
            "invalid".to_string(),
            "call_invalid".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let invalid_id = *assembly.item_ids.get("invalid").unwrap();
    assembly
        .complete(&mut session, "invalid", "{}".to_string())
        .unwrap();

    assembly
        .start(
            &mut session,
            "incomplete".to_string(),
            "call_incomplete".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let incomplete_id = *assembly.item_ids.get("incomplete").unwrap();
    assembly.fail_incomplete(&mut session);

    assembly
        .start(
            &mut session,
            "duplicate".to_string(),
            "call_duplicate".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let duplicate_id = *assembly.item_ids.get("duplicate").unwrap();
    assert!(
        assembly
            .start(
                &mut session,
                "duplicate".to_string(),
                "call_duplicate".to_string(),
                "shell".to_string(),
            )
            .is_err()
    );

    for item_id in [invalid_id, incomplete_id, duplicate_id] {
        assert_eq!(
            session.tool_item_status(item_id),
            Some(ToolItemStatus::Failed)
        );
        assert_eq!(shell_error(&session, item_id)["status"], "failed");
    }
}

#[test]
fn oversized_and_ineligible_shell_calls_persist_structured_errors() {
    let mut session = Session::default();
    session.start_assistant_turn();
    let mut oversized = shell_assembly(
        vec!["shell".to_string()],
        ToolLimits {
            arguments_bytes: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    );
    oversized
        .start(
            &mut session,
            "oversized".to_string(),
            "call_oversized".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let oversized_id = *oversized.item_ids.get("oversized").unwrap();
    oversized
        .append_delta(&mut session, "oversized", "xx".to_string())
        .unwrap();

    let mut ineligible = shell_assembly(Vec::new(), ToolLimits::default());
    ineligible
        .start(
            &mut session,
            "ineligible".to_string(),
            "call_ineligible".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let ineligible_id = *ineligible.item_ids.get("ineligible").unwrap();
    ineligible
        .complete(
            &mut session,
            "ineligible",
            r#"{"command":"pwd"}"#.to_string(),
        )
        .unwrap();

    for item_id in [oversized_id, ineligible_id] {
        assert_eq!(
            session.tool_item_status(item_id),
            Some(ToolItemStatus::Failed)
        );
        assert_eq!(shell_error(&session, item_id)["status"], "failed");
    }
}
#[tokio::test]
async fn shell_settlement_does_not_interrupt_for_materializing_user_input() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        state.path().to_path_buf(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, mut session) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();
    session.start_assistant_turn();
    let tool_id = session
        .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
        .unwrap();
    session
        .prepare_provider_tool(
            tool_id,
            crate::tool::GateRequest {
                arguments: serde_json::from_str(
                    session.provider_tool_item(tool_id).unwrap().input(),
                )
                .unwrap(),
                approval: Some(crate::tool::ToolApproval {
                    title: "Run shell command".into(),
                    details: serde_json::json!({}),
                }),
                exclusive_resource: None,
            },
        )
        .unwrap();
    session.approve_provider_tool(tool_id).unwrap();
    session.start_provider_tool_item(tool_id).unwrap();
    session.await_tool_response();
    let user_id = session.create_pending_user_turn(UserMessage::new("@context.txt"));
    session.start_user_turn_materialization(user_id).unwrap();
    let (tx, _rx) = mpsc::channel(16);
    let mut scheduler = Scheduler::new();
    let mut materialization = None;
    let mut allow = false;
    let result = ShellResult::completed("workspace", "", Some(0), None, false, false, false);
    handle_scheduler_event(
        &mut session,
        &mut runtime,
        &tx,
        &mut scheduler,
        &mut materialization,
        &mut allow,
        Some(SchedulerEvent::Finished {
            sequence: 0,
            item_id: tool_id,
            result: crate::tool::ToolResult::from_execution(
                crate::agent::tools::shell::shell_execution_result(result),
                true,
            ),
            work: crate::tool::SchedulerWork::ProviderTool,
        }),
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::Completed)
    );
    assert!(session.has_active_assistant_turn());
    assert!(!session.has_ready_user_turn());
    assert!(
        matches!(&session.turns()[1], Turn::User(user) if user.status() == UserTurnStatus::Materializing)
    );
}
#[tokio::test]
async fn cancellation_and_session_changes_preserve_reads_and_revoke_shell_approval() {
    for action in ["cancel", "new"] {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let session_id = session.id();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(first).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
        session.start_assistant_turn();
        let shell_id = session
            .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session
            .prepare_provider_tool(
                shell_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(shell_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        session.approve_provider_tool(shell_id).unwrap();
        session.await_tool_response();
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow = false;
        enqueue_user_message(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut materialization,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("@context.txt"),
        )
        .await
        .unwrap();
        assert!(materialization.is_some());
        let command = match action {
            "cancel" => Command::Cancel,
            _ => Command::NewSession,
        };
        process_idle_command(
            &mut LoopRole::Root(None),
            None,
            &mut session,
            &mut runtime,
            command,
            &tx,
            &mut CallSettings::default(),
            &PromptModeRegistry::built_in(),
            &mut "code".to_string(),
            &mut allow,
            &mut scheduler,
            &mut materialization,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut None,
        )
        .await
        .unwrap();
        assert!(scheduler.is_idle());
        let saved = store.read(session_id).unwrap().session;
        assert_eq!(
            saved.tool_item_status(shell_id),
            Some(ToolItemStatus::Cancelled)
        );
        let (_, recovered) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session_id)).unwrap();
        assert_eq!(recovered.pending_restorations()[0].items, ["@context.txt"]);
        assert!(!recovered.has_ready_user_turn());
    }
}
