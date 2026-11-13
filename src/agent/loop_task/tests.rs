use super::harness::{ChannelProvider, HoldTool, LoopHarness, seed};
use super::root_subagents::root_scoped_command;
use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::identity::Same;
use crate::project::Project;
use crate::session_store::SessionStore;
use std::num::NonZeroUsize;

/// A store+session pre-persisted at `workspace` (so files placed there before
/// the loop starts are visible to it once resumed), ready for
/// `LoopHarness::root_resumed`. `LoopHarness::root` builds its own anonymous
/// tempdir internally and never exposes it, so tests that need a real project
/// workspace (actual files on disk for `@mention` materialization) construct
/// the store themselves and resume it instead.
fn seeded_root(workspace: &std::path::Path) -> (tempfile::TempDir, SessionStore, uuid::Uuid) {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace).unwrap(),
    );
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = session_view.observe();
    let id = session.id();
    seed(&store, &session);
    (state, store, id)
}

/// An inert placeholder provider for a `LoopHarness::root`/`root_resumed`
/// argument the test never drives (its `stream()` is invoked but fed no
/// events, so it just blocks -- harmless for tests that finish before a
/// provider call would matter).
fn inert_provider() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

#[test]
fn child_response_final_answer_excludes_narration_before_the_last_tool_call() {
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, ToolItem, ToolItemOrigin, ToolItemStatus, TurnStatus,
        fixture_tool_result,
    };
    let now = chrono::Utc::now();
    let tool = ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "file contents".into(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("call-1"));
    let turn = AssistantTurn::for_test(
        TurnStatus::Finalized,
        now,
        vec![
            Item::Response(ResponseItem::for_test("Let me check the file.")),
            Item::Tool(tool),
            Item::Response(ResponseItem::for_test("Based on that, the answer is 42.")),
        ],
    );
    let session = Session::with_turns_for_test(vec![Turn::Assistant(turn)]);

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
        AssistantTurn, Item, ResponseItem, ToolItem, ToolItemOrigin, ToolItemStatus, TurnStatus,
        fixture_tool_result,
    };
    let now = chrono::Utc::now();
    let tool = ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "file contents".into(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("call-1"));
    let turn = AssistantTurn::for_test(
        TurnStatus::Finalized,
        now,
        vec![
            Item::Response(ResponseItem::for_test("Let me check the file.")),
            Item::Tool(tool),
        ],
    );
    let session = Session::with_turns_for_test(vec![Turn::Assistant(turn)]);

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
    let model = |provider, name| ModelId::from_legacy(provider, name);
    let model_a = model(ProviderKind::OpenAi, "model-a");
    let base: LaunchGeneration = (session, model_a.clone(), "mode-a".into(), 0);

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
        &(other_session, model_a.clone(), "mode-a".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(
            session,
            model(ProviderKind::OpenAi, "model-b"),
            "mode-a".into(),
            0
        )
    ));
    assert!(
        launch_context_stale(
            Some(&base),
            &(
                session,
                model(ProviderKind::OpenRouter, "model-a"),
                "mode-a".into(),
                0
            )
        ),
        "a provider change alone invalidates the launch context"
    );
    assert!(launch_context_stale(
        Some(&base),
        &(session, model_a.clone(), "mode-b".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(session, model_a.clone(), "mode-a".into(), 1)
    ));
}

/// Converted via `LoopHarness::root_resumed`, which drives activation
/// (`prepare_activated_session`) through the loop's real startup path. The
/// "cancel" case swaps in a `HoldTool` registered under the name `"skill"`
/// in place of the real `SkillTool`: cancellation must land while the load
/// is still in flight to exercise the same code path the original
/// private-helper test hit by calling `scheduler.cancel()` before ever
/// draining an event, and the real `SkillTool` reads a tiny local file fast
/// enough that racing a `Command::Cancel` against it without a pause point
/// would be flaky. `Command::Cancel`'s handler calls
/// `restore_cancelled_materialization` for any turn still `Materializing`
/// regardless of whether its tool call already reached `Running`, so this
/// still exercises the real production cancellation path.
#[tokio::test]
async fn skill_preparation_checkpoints_success_rejection_and_cancellation() {
    for outcome in ["success", "missing", "cancel"] {
        let workspace = tempfile::tempdir().unwrap();
        let package = workspace.path().join(".agents/skills/review");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: review\ndescription: Review\n---\nFull instructions",
        )
        .unwrap();
        let limits = ToolLimits::default();
        if outcome == "missing" {
            std::fs::remove_file(package.join("SKILL.md")).unwrap();
        }

        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (_runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let mut session = session_view.observe();
        let text = "/review plain arguments";
        let message = UserMessage::with_skill(
            text,
            crate::agent::types::SkillRequest {
                name: "review".into(),
                arguments: "plain arguments".into(),
            },
        );
        // Activation of a never-submitted request follows the same preparation path.
        session.create_pending_user_turn(message).unwrap();
        let session_id = session.id();
        seed(&store, &session);

        let mut tools = crate::tool::file_tools(workspace.path(), &limits).unwrap();
        let hold = if outcome == "cancel" {
            let hold = Arc::new(HoldTool::new("skill"));
            tools.push(hold.clone() as Arc<dyn crate::tool::Tool>);
            Some(hold)
        } else {
            let catalog =
                crate::skills::SkillCatalog::discover(None, workspace.path(), None, &limits);
            tools.push(Arc::new(crate::tool::SkillTool::new(
                Arc::new(catalog),
                &limits,
            )));
            None
        };

        let mut harness = LoopHarness::root_resumed(
            state,
            store,
            session_id,
            inert_provider(),
            Arc::new(inert_provider()),
            tools,
        );

        if let Some(hold) = &hold {
            tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
                .await
                .unwrap();
            harness.send(Command::Cancel);
            hold.release.notify_one();
        }

        if outcome == "success" {
            let ready = harness
                .session_until(|session| session.has_ready_user_turn())
                .await;
            let session = ready;
            let Turn::User(user) = &*session.turns()[0] else {
                panic!("user")
            };
            assert_eq!(user.tool_items()[0].name(), "skill");
            assert_eq!(user.tool_items()[0].output(), Some("Full instructions"));
            // The snapshot must not get ahead of the durable checkpoint: the
            // stored record already holds the materialized skill result. (Its
            // turn status may have moved on to a provider attempt by now, so
            // only the persisted result is asserted.)
            let record = harness.record(harness.id).await;
            let Turn::User(stored) = &*record.turns()[0] else {
                panic!("stored user turn")
            };
            assert_eq!(stored.tool_items()[0].output(), Some("Full instructions"));
        } else {
            let restored = harness
                .session_until(|session| !session.pending_restorations().is_empty())
                .await;
            assert_eq!(restored.pending_restorations()[0].items, [text]);
            // The restored text is back in the composer and the live Session has no turns. Until
            // the UI acknowledges the restoration, a record may remain only to hold it: either the
            // restoration itself or the Materializing turn that resume recovers into one.
            assert!(harness.view().observe().turns().is_empty());
            harness.flush().await;
            if let Ok(record) = harness.store.read(harness.id) {
                assert!(
                    !record.session.pending_restorations().is_empty()
                        || record.session.turns().iter().any(|turn| matches!(
                            turn.as_user().map(|user| user.status()),
                            Some(UserTurnStatus::Materializing)
                        ))
                );
            }
            // Once acknowledged, the root has no turns and no record, so `--continue` cannot
            // resume the rejected request.
            harness.send(Command::AcknowledgeRestoration {
                session_id: harness.id,
                turn_ids: restored
                    .pending_restorations()
                    .iter()
                    .map(|turn| turn.turn_id)
                    .collect(),
            });
            harness
                .session_until(|session| session.pending_restorations().is_empty())
                .await;
            harness.flush().await;
            assert!(harness.store.read(harness.id).is_err());
            assert!(harness.store.latest().unwrap().is_none());
        }
    }
}

#[test]
fn skill_steering_invalidates_ready_before_checkpoint() {
    let mut session = Session::new();
    let id = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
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
        session.start_assistant_turn().unwrap();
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

/// Appends a provider tool call and moves the turn to `AwaitingToolResponse`
/// without preparing or starting it, so the tool item is left genuinely
/// `Pending` (no `canonical_arguments`, no gate). Replaces two call sites
/// that used to construct a `Running` item via `running_todo` and then poke
/// its private `status`/`canonical_arguments` fields back to a pending
/// shape -- equivalent to what it replaces, but reachable through the public
/// `Session` API alone.
fn pending_todo(session: &mut Session, call: &str) -> ItemId {
    if !session.resume_assistant_continuation() && !session.has_active_assistant_turn() {
        session.start_assistant_turn().unwrap();
    }
    let id = session
        .append_provider_tool_call(call, call, "todo", r#"{"todos":[]}"#)
        .unwrap();
    session.await_tool_response();
    id
}

async fn finish_todo(
    session: &mut Session,
    runtime: &mut LiveSession,
    allow: &mut bool,
    id: ItemId,
    result: crate::tool::ToolResult,
) -> Result<(), AgentError> {
    let mut work = WorkState::new(Scheduler::new(), *allow);
    runtime.publish(session);
    let settled = handle_scheduler_event(
        runtime,
        &mut work,
        Some(SchedulerEvent::Finished {
            sequence: 0,
            item_id: id,
            result,
            work: crate::tool::SchedulerWork::ProviderTool,
        }),
    );
    *session = runtime.session().clone();
    *allow = work.allow_startup_call;
    settled
}

#[tokio::test]
async fn todo_settlement_persists_before_snapshot_and_ignores_duplicate_completion() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let id = running_todo(&mut session, "first");
    let expected = todo_snapshot("Keep the complete text", "in_progress");
    let mut allow = false;
    finish_todo(
        &mut session,
        &mut runtime,
        &mut allow,
        id,
        todo_success(expected.clone()),
    )
    .await
    .unwrap();
    assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
    runtime.flush().await;
    let stored = store.read(session.id()).unwrap().session;
    assert_eq!(stored.todos(), session.todos());
    assert_eq!(
        stored.provider_tool_item(id).unwrap().result(),
        session.provider_tool_item(id).unwrap().result()
    );
    assert_eq!(session_view.observe().todos(), stored.todos());
    assert!(allow);
    let before = session.clone();
    finish_todo(
        &mut session,
        &mut runtime,
        &mut allow,
        id,
        todo_success(todo_snapshot("duplicate", "done")),
    )
    .await
    .unwrap();
    assert_eq!(session.durable_snapshot(), before.durable_snapshot());
}

#[tokio::test]
async fn todo_settlement_validates_success_and_preserves_state_for_other_outcomes() {
    use crate::tool::{ToolError, ToolResult};
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, session_view) =
        LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    session
        .replace_todos(
            serde_json::from_value(todo_snapshot("previous", "todo")["todos"].clone()).unwrap(),
        )
        .unwrap();
    let before = session.todos().clone();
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
        let id = if result.status() == crate::tool::ToolStatus::Cancelled {
            // Cancellation before admission has a pending Tool Item.
            pending_todo(&mut session, &format!("call_{index}"))
        } else {
            running_todo(&mut session, &format!("call_{index}"))
        };
        finish_todo(&mut session, &mut runtime, &mut false, id, result)
            .await
            .unwrap();
        assert_eq!(*session.todos(), before);
        if index < 3 {
            assert_eq!(
                session
                    .provider_tool_item(id)
                    .unwrap()
                    .result()
                    .unwrap()
                    .code(),
                Some("protocol_error")
            );
        }
    }
}

#[tokio::test]
async fn todo_last_successful_settlement_wins_and_replacement_can_reopen_reorder_or_clear() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let first = running_todo(&mut session, "first");
    let second = running_todo(&mut session, "second");
    let newer_call = todo_snapshot("second call settled first", "done");
    finish_todo(
        &mut session,
        &mut runtime,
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
            .output()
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
        finish_todo(&mut session, &mut runtime, &mut false, id, todo_success(snapshot.clone())).await.unwrap();
        assert_eq!(serde_json::json!(session.todos()), snapshot["todos"]);
        runtime.flush().await;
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
        let store = SessionStore::for_test(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let mut session = session_view.observe();
        let original_id = session.id();
        // The scheduler must perform the pending -> running transition itself.
        let id = pending_todo(&mut session, "drained");
        let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
        let expected = todo_snapshot("completed before interruption", "done");
        let mut work = WorkState::new(Scheduler::new(), false);
        work.scheduler.admit(ToolInvocation::registered(
            0,
            id,
            Arc::new(NotifyingTodo {
                tool: Default::default(),
                completed: std::sync::Mutex::new(Some(completed_tx)),
            }),
            expected.clone(),
        ));
        runtime.publish(&session);
        for _ in 0..2 {
            let event = work.scheduler.next_event().await;
            assert!(matches!(
                event,
                Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Started { .. })
            ));
            handle_scheduler_event(&mut runtime, &mut work, event).unwrap();
        }
        // Completion is ready, but the Agent has not consumed its terminal event.
        completed_rx.await.unwrap();
        cancel_and_drain_scheduler(&mut runtime, &mut work)
            .await
            .unwrap();
        session = runtime.session().clone();
        if new_session {
            session = runtime.begin_new_session(CallSettings::default());
            assert!(session.todos().is_empty());
        } else {
            assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
        }
        runtime.flush().await;
        let stored = store.read(original_id).unwrap().session;
        assert_eq!(serde_json::json!(stored.todos()), expected["todos"]);
        assert_eq!(stored.tool_item_status(id), Some(ToolItemStatus::Completed));
    }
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
    assert_eq!(
        root_scoped_command(
            root,
            root,
            Command::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into()
            }
        ),
        None
    );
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
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(turn_id).unwrap();
    append_pending_user_turn(None, &mut session, UserMessage::new("also @missing.txt")).unwrap();
    seed(&store, &session);

    let (_, recovered_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let recovered = recovered_view.observe();
    assert!(
        !recovered.has_ready_user_turn(),
        "unread references must not be provider eligible"
    );
}

/// A provider whose single scripted call issues one tool call to `"hold"`;
/// any later call (the native continuation started once that tool settles)
/// just blocks forever, since this test never needs to observe it.
struct HoldToolCallProvider(std::sync::atomic::AtomicUsize);
impl Provider for HoldToolCallProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return Box::pin(futures::stream::pending());
        }
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "hold-item".into(),
                call_id: "hold-call".into(),
                name: "hold".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "hold-item".into(),
                arguments: "{}".into(),
            },
            ProviderEvent::Done {
                stop_reason: crate::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

/// User-owned variant: a `@path` mention materializes through the registered
/// `"read"` tool, so a `HoldTool` under that name pauses the materialization read. Once released,
/// the finished result reaches the record and the read ran exactly once.
#[tokio::test]
async fn completed_user_owned_outcomes_are_saved_without_re_running_the_read() {
    let read = Arc::new(HoldTool::new("read"));
    let harness = LoopHarness::root(
        inert_provider(),
        Arc::new(inert_provider()),
        vec![read.clone() as Arc<dyn crate::tool::Tool>],
    );

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "read @context.txt".into(),
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
        .await
        .unwrap();
    let user_read_status = |session: &Session| {
        session
            .turns()
            .iter()
            .map(|turn| &**turn)
            .find_map(|turn| match turn {
                Turn::User(user) => user.tool_items().front().map(|item| item.status()),
                _ => None,
            })
    };
    read.release.notify_one();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if user_read_status(&harness.record(harness.id).await) == Some(ToolItemStatus::Completed) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "completed read never reached disk"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(read.executions(), 1, "the read must run exactly once");
}

/// Provider-owned variant of the completed-outcome scenario; the user-owned
/// (materialization-read) counterpart is
/// `completed_user_owned_outcomes_are_saved_without_re_running_the_read`.
#[tokio::test]
async fn completed_outcomes_are_saved_with_the_captured_result() {
    let hold = Arc::new(HoldTool::new("hold"));
    let harness = LoopHarness::root(
        HoldToolCallProvider(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
    );

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "call the hold tool".into(),
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    hold.release.notify_one();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let status = harness
            .record(harness.id)
            .await
            .turns()
            .iter()
            .map(|turn| &**turn)
            .find_map(|turn| match turn {
                Turn::Assistant(assistant) => {
                    assistant.items().iter().find_map(|item| match &**item {
                        crate::agent::types::Item::Tool(tool) if tool.name() == "hold" => {
                            Some(tool.status())
                        }
                        _ => None,
                    })
                }
                _ => None,
            });
        if status == Some(ToolItemStatus::Completed) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "completed tool never reached disk"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(hold.executions(), 1, "the tool must run exactly once");
    // The saved result is the one the tool returned.
    let stored = harness.record(harness.id).await;
    let persisted_output = stored
        .turns()
        .iter()
        .map(|turn| &**turn)
        .find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
                crate::agent::types::Item::Tool(tool) if tool.name() == "hold" => tool.output(),
                _ => None,
            }),
            _ => None,
        });
    assert_eq!(persisted_output, Some("held"));
}

#[tokio::test]
async fn agent_mentions_enqueue_without_materialization_and_force_colliding_file_reads() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("general"), "file contents").unwrap();
    let (state, store, session_id) = seeded_root(workspace.path());
    let tools = crate::tool::file_tools(workspace.path(), &ToolLimits::default()).unwrap();
    let mut harness = LoopHarness::root_resumed(
        state,
        store,
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        tools,
    );

    // "general" also names a built-in agent (`LoopHarness::root` always wires
    // the default `AgentCatalog`), so a bare `@general` mention must resolve
    // as an agent reference and never enter file materialization.
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "Ask @general to inspect this".into(),
    });
    let ready = harness
        .session_until(|session| !session.turns().is_empty())
        .await;
    let session = ready;
    let Turn::User(user) = &*session.turns()[0] else {
        unreachable!()
    };
    assert_eq!(user.items()[0].text(), "Ask @general to inspect this");
    assert!(
        user.tool_items().is_empty() && user.status() != UserTurnStatus::Materializing,
        "agent-only text must not enter file materialization"
    );

    // An explicit `./` prefix is the escape hatch for a collision with an
    // agent name: it must still schedule a real file read for the new turn.
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "also @./general".into(),
    });
    // The read's tool item is what the explicit ./ leaves on the turn. `Materializing` itself
    // is transient: the loop can finish the read before a waiter is polled, so a wait for it
    // times out intermittently.
    harness
        .session_until(|session| matches!(session.turns().back().map(|turn| &**turn), Some(Turn::User(user)) if !user.tool_items().is_empty()))
        .await;
}

/// Converted via `LoopHarness::root_resumed` rather than stepping the
/// scheduler by hand. `mark_user_turn_ready` itself doesn't close the
/// accumulation window, but `select_ready_user_turns` does once the loop starts
/// a provider call for the Ready turn -- so this test relies on the second
/// enqueue being handled before the first read settles and the turn starts
/// submitting. It is queued before the spawned loop first runs on the
/// current-thread test runtime, which makes that ordering hold in practice;
/// it is not forced by a pause point. If this ever times out, suspect that
/// ordering rather than the accumulation rule.
#[tokio::test]
async fn activated_pending_references_keep_accumulating_while_reads_are_running() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("first.txt"), "first").unwrap();
    std::fs::write(workspace.path().join("second.txt"), "second").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("@first.txt"))
        .unwrap();
    let session_id = session.id();
    seed(&store, &session);

    let tools = crate::tool::file_tools(workspace.path(), &ToolLimits::default()).unwrap();
    let mut harness = LoopHarness::root_resumed(
        state,
        store,
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        tools,
    );

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "also @second.txt".into(),
    });

    let ready = harness
        .session_until(|session| matches!(session.turns().iter().map(|turn| &**turn).collect::<Vec<_>>().as_slice(), [Turn::User(user)]
                    if user.status() == UserTurnStatus::Ready && user.items().len() == 2))
        .await;
    let session = ready;
    let Turn::User(user) = &*session.turns()[0] else {
        unreachable!()
    };
    assert_eq!(user.id(), turn_id);
    assert_eq!(user.status(), UserTurnStatus::Ready);
    assert_eq!(user.items().len(), 2);
    assert_eq!(user.tool_items().len(), 2);
    session.assert_round_trips_for_test();
}

#[tokio::test]
async fn rejected_text_is_kept_as_a_restoration_in_the_published_session() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());

    let submission_id = uuid::Uuid::new_v4();
    harness.send(Command::SubmitComposer {
        submission_id,
        text: "keep @../invalid.txt".into(),
    });
    // A turn with only an invalid reference is rejected wholesale: the turn is gone and its
    // text is kept as a pending restoration in the published Session. A root without turns is
    // never written, so the restoration is not durable until the next turn is saved.
    let published = harness
        .session_until(|session| !session.pending_restorations().is_empty())
        .await;
    assert!(published.turns().is_empty());
    assert_eq!(
        published.pending_restorations()[0].items,
        ["keep @../invalid.txt"]
    );
    harness.flush().await;
    if let Ok(record) = harness.store.read(harness.id) {
        assert!(
            !record.session.turns().is_empty(),
            "a root without turns is never written"
        );
    }
}

#[tokio::test]
async fn oversized_input_is_rejected_without_mutation_and_agent_can_continue() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());

    let oversized_id = uuid::Uuid::new_v4();
    harness.send(Command::SubmitComposer {
        submission_id: oversized_id,
        text: "é".repeat(32_001),
    });
    let outcome = harness
        .session_until(|session| {
            session
                .live()
                .submission()
                .is_some_and(|o| o.id == oversized_id)
        })
        .await;
    assert!(outcome.live().submission().unwrap().result.is_err());
    harness.flush().await;
    assert!(
        harness.store.read(harness.id).is_err(),
        "oversized input must not persist a turn"
    );

    let accepted_id = uuid::Uuid::new_v4();
    harness.send(Command::SubmitComposer {
        submission_id: accepted_id,
        text: "é".repeat(32_000),
    });
    let outcome = harness
        .session_until(|session| {
            session
                .live()
                .submission()
                .is_some_and(|o| o.id == accepted_id)
        })
        .await;
    assert!(outcome.live().submission().unwrap().result.is_ok());
    assert_eq!(
        harness.record(harness.id).await.turns().len(),
        1,
        "the agent can continue after a rejected submission"
    );
}

/// The first provider-owned tool item named `name` in `session`.
fn provider_tool<'a>(
    session: &'a Session,
    name: &str,
) -> Option<&'a crate::agent::types::ToolItem> {
    session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
                crate::agent::types::Item::Tool(tool) if tool.name() == name => Some(tool),
                _ => None,
            }),
            _ => None,
        })
}

fn shell_approval() -> crate::tool::ApprovalRequest {
    crate::tool::ApprovalRequest {
        shell: None,
        title: "Run shell command".into(),
        details: serde_json::json!({}),
    }
}

/// Starts a provider call that issues one approval-gated `shell` tool call and
/// leaves its stream open, then returns the sender driving that stream and the
/// shell item's id once it is awaiting approval.
async fn open_stream_awaiting_shell_approval(
    harness: &mut LoopHarness,
    calls: &mut mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) -> (mpsc::UnboundedSender<ProviderEvent>, uuid::Uuid) {
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "first".into(),
    });
    let call = tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "shell-item".into(),
        call_id: "shell-call".into(),
        name: "shell".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "shell-item".into(),
        arguments: r#"{"command":"pwd"}"#.into(),
    })
    .unwrap();
    let awaiting = harness
        .session_until(|session| {
            provider_tool(session, "shell")
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
        })
        .await;
    let session = awaiting;
    (call, provider_tool(&session, "shell").unwrap().id)
}

#[tokio::test]
async fn accepted_stream_failure_preserves_next_turn_reads_for_submission() {
    for failure in [
        None,
        Some(ProviderEvent::Error(
            crate::provider::types::ProviderError::Network {
                message: "connection lost".into(),
                retryable: true,
            },
        )),
    ] {
        let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
        let read = Arc::new(HoldTool::new("read").output("next context"));
        let (calls_tx, mut calls) = mpsc::unbounded_channel();
        let mut harness = LoopHarness::root(
            ChannelProvider(calls_tx),
            Arc::new(inert_provider()),
            vec![
                shell.clone() as Arc<dyn crate::tool::Tool>,
                read.clone() as Arc<dyn crate::tool::Tool>,
            ],
        );
        let (call, _) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;

        // The next turn's read is now running (held), and the still-open stream
        // then fails: the shell call must be cancelled, but the user's
        // preparation must survive and still reach the next provider call.
        harness.send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "next @next.txt".into(),
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
            .await
            .unwrap();
        match failure {
            Some(event) => call.send(event).unwrap(),
            None => drop(call),
        }
        harness
            .session_until(|session| {
                provider_tool(session, "shell")
                    .is_some_and(|tool| tool.status() == ToolItemStatus::Cancelled)
            })
            .await;
        read.release.notify_one();

        let ready = harness
            // The turn may already be a provider attempt by the time the view is read.
            .session_until(|session| matches!(session.turns().back().map(|turn| &**turn), Some(Turn::User(user)) if matches!(user.status(), UserTurnStatus::Ready | UserTurnStatus::Submitting)))
            .await;
        let session = ready;
        assert!(matches!(
            provider_tool(&session, "shell")
                .unwrap()
                .result()
                .unwrap()
                .status(),
            crate::tool::ToolStatus::Cancelled
        ));
        assert!(
            matches!(&*session.turns()[1], Turn::Assistant(turn) if turn.status() == crate::agent::types::TurnStatus::Interrupted)
        );
        // The preserved read is durable, not just in the emitted snapshot. (The
        // turn's status may already be a provider attempt by now, so only the
        // stored read output is asserted.)
        let stored = harness.record(harness.id).await;
        let Some(Turn::User(stored_user)) = stored.turns().back().map(|turn| &**turn) else {
            panic!("stored next user turn")
        };
        assert_eq!(stored_user.tool_items()[0].output(), Some("next context"));
        let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
        assert!(prompt.iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::ToolOutput {output, ..} if output.contains("next context"))));
        assert_eq!(read.executions(), 1);
        // The preserved read feeds a fresh provider call.
        tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
            .await
            .expect("next provider call after stream failure")
            .unwrap();
    }
}

#[tokio::test]
async fn drained_materialization_ignores_late_success_and_preserves_durable_text() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let mut work = WorkState::new(Scheduler::new(), false);
    let registry = crate::agent::projection::test_registry_at(workspace.path());
    let tool_limits = ToolLimits::default();
    let prompt_modes = PromptModeRegistry::built_in();
    let instruction_set = InstructionSet::default();
    let skills = crate::skills::SkillCatalog::default();
    let rules = crate::agent::shell_permissions::LoopRules::None;
    runtime.publish(&session);
    enqueue_user_message(
        LoopEnv {
            catalog: None,
            prompt_modes: &prompt_modes,
            instruction_set: &instruction_set,
            registry: &registry,
            tool_limits: &tool_limits,
            skills: &skills,
            rules: &rules,
            provider_statuses: None,
        },
        &mut runtime,
        &mut work,
        uuid::Uuid::new_v4(),
        UserMessage::new("read @context.txt"),
    )
    .await
    .unwrap();
    let Some(SchedulerEvent::Started { item_id, .. }) = (loop {
        let event = work.scheduler.next_event().await;
        if !matches!(event, Some(SchedulerEvent::Prepared { .. })) {
            break event;
        }
    }) else {
        panic!("expected read start")
    };
    assert!(work.scheduler.acknowledge_started(item_id));
    let late_success = work.scheduler.next_event().await;
    assert!(matches!(
        &late_success,
        Some(SchedulerEvent::Finished {
            result: crate::tool::ToolResult::Completed { .. },
            ..
        })
    ));
    cancel_and_drain_scheduler(&mut runtime, &mut work)
        .await
        .unwrap();
    handle_scheduler_event(&mut runtime, &mut work, late_success).unwrap();
    session = runtime.session().clone();
    let Turn::User(user) = &*session.turns()[0] else {
        panic!("expected user")
    };
    assert_eq!(user.status(), UserTurnStatus::Materializing);
    assert!(user.tool_items().is_empty());
    runtime.flush().await;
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
    session.start_assistant_turn().unwrap();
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
    session.start_assistant_turn().unwrap();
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
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let read = Arc::new(HoldTool::new("read"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![
            shell.clone() as Arc<dyn crate::tool::Tool>,
            read.clone() as Arc<dyn crate::tool::Tool>,
        ],
    );
    let (call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    call.send(ProviderEvent::Done {
        stop_reason: crate::provider::types::StopReason::EndTurn,
    })
    .unwrap();
    harness
        .session_until(|session| !session.awaiting_approvals().is_empty())
        .await;

    // Approving starts the shell call; then submit input whose file read is
    // still running (held) when the shell call settles.
    harness.send(Command::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), shell.entered.notified())
        .await
        .unwrap();
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "@context.txt".into(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
        .await
        .unwrap();

    shell.release.notify_one();
    let settled = harness
        .session_until(|session| {
            session.tool_item_status(shell_id) == Some(ToolItemStatus::Completed)
        })
        .await;
    let session = settled;
    assert!(session.has_active_assistant_turn());
    assert!(!session.has_ready_user_turn());
    assert!(
        matches!(session.turns().back().map(|turn| &**turn), Some(Turn::User(user)) if user.status() == UserTurnStatus::Materializing)
    );
}

#[tokio::test]
async fn cancellation_and_session_changes_preserve_reads_and_cancel_a_waiting_shell_approval() {
    for action in ["cancel", "new"] {
        let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
        let read = Arc::new(HoldTool::new("read"));
        let (calls_tx, mut calls) = mpsc::unbounded_channel();
        let mut harness = LoopHarness::root(
            ChannelProvider(calls_tx),
            Arc::new(inert_provider()),
            vec![
                shell.clone() as Arc<dyn crate::tool::Tool>,
                read.clone() as Arc<dyn crate::tool::Tool>,
            ],
        );
        let (call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
        call.send(ProviderEvent::Done {
            stop_reason: crate::provider::types::StopReason::EndTurn,
        })
        .unwrap();
        harness
            .session_until(|session| !session.awaiting_approvals().is_empty())
            .await;

        // Leave the shell call waiting for a decision, then submit input whose
        // file read is still running (held).
        harness.send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "@context.txt".into(),
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
            .await
            .unwrap();

        harness.send(match action {
            "cancel" => Command::Cancel,
            _ => Command::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into(),
            },
        });
        // Cancelling the held read blocks in `HoldTool` until released.
        tokio::time::timeout(std::time::Duration::from_secs(2), read.signalled.notified())
            .await
            .unwrap();
        read.release.notify_one();

        // The abandoned session must durably revoke the shell approval, and
        // recovery must keep the unfinished read's text for restoration.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let saved = loop {
            harness.flush().await;
            let saved = harness.store.read(harness.id).unwrap().session;
            if saved.tool_item_status(shell_id) == Some(ToolItemStatus::Cancelled) {
                break saved;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{action}: cancellation never reached disk"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert!(!saved.has_ready_user_turn());
        assert_eq!(shell.executions(), 1);
        assert_eq!(read.executions(), 1);
        let (_, recovered) = LiveSession::start_mode(
            harness.store.clone(),
            StartupSessionMode::Resume(harness.id),
        )
        .unwrap();
        let recovered = recovered.observe();
        assert_eq!(recovered.pending_restorations()[0].items, ["@context.txt"]);
        assert!(!recovered.has_ready_user_turn());
    }
}

#[tokio::test]
async fn configured_shell_rules_reach_runtime_tools() {
    use crate::agent::shell_permissions::{PermissionRule, ShellPermissions, ShellRules};
    use crate::tool::ToolContext;

    let root = tempfile::tempdir().unwrap();
    let rules = ShellRules::try_from(vec![
        PermissionRule::try_from("touch *".to_owned()).unwrap(),
    ])
    .unwrap();
    let (permissions, _writer) = ShellPermissions::new(
        rules,
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let registry = runtime_tools(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        Arc::default(),
        &[],
        permissions,
    )
    .unwrap();
    let lookup = |command: &str| {
        registry
            .lookup("shell", &serde_json::json!({ "command": command }), "build")
            .expect("shell tool is registered")
    };

    // The configured rule skips the prompt and the command runs.
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let permitted = lookup("touch made");
    let task = tokio::spawn(async move {
        permitted
            .execute(serde_json::json!({"command": "touch made"}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    assert!(gate.request.approval.is_none());
    gate.decision.send(Ok(())).unwrap();
    task.await.unwrap().unwrap();
    assert!(root.path().join("made").exists());

    // A command no rule covers still prompts, offering a rule.
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let prompted = lookup("rm made");
    let task = tokio::spawn(async move {
        prompted
            .execute(serde_json::json!({"command": "rm made"}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    let approval = gate.request.approval.as_ref().expect("prompts");
    let shell = approval.shell.as_ref().expect("shell approval");
    assert_eq!(shell.command, "rm made");
    assert_eq!(
        shell
            .offer
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["rm made"]
    );
    gate.decision
        .send(Err(crate::tool::ToolError::denied("no")))
        .unwrap();
    let _ = task.await.unwrap();
    assert!(root.path().join("made").exists());
}

#[tokio::test]
async fn configured_read_roots_reach_the_read_tool() {
    use crate::agent::shell_permissions::ShellPermissions;
    use crate::agent::workspace_scope::ReadRoot;
    use crate::tool::ToolContext;

    let workspace = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("notes.txt"), "from another repo").unwrap();
    let root = ReadRoot::try_from(other.path().display().to_string()).unwrap();
    let registry = runtime_tools(
        workspace.path().to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        Arc::default(),
        std::slice::from_ref(&root),
        ShellPermissions::prompt_always(),
    )
    .unwrap();
    let path = other.path().join("notes.txt").display().to_string();

    let read = registry
        .lookup("read", &serde_json::json!({ "path": path }), "build")
        .expect("read tool");
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        read.execute(serde_json::json!({"path": path}), context)
            .await
    });
    runtime
        .requests
        .recv()
        .await
        .unwrap()
        .decision
        .send(Ok(()))
        .unwrap();
    assert_eq!(task.await.unwrap().unwrap().text, "1: from another repo");
}

#[test]
fn a_denial_tells_the_model_the_users_note_when_there_is_one() {
    let note = ApprovalNote::parse("too risky").unwrap();
    assert_eq!(
        Ruling::denial_message(Some(&note)),
        "denied by user: too risky"
    );
    assert_eq!(Ruling::denial_message(None), "denied by user");
}

/// The decision rejection the Agent published for one prompt, if any.
pub(super) fn rejection_of(
    session: &crate::agent::types::Session,
    owner: uuid::Uuid,
    tool_item_id: ItemId,
) -> Option<DecisionRejection> {
    use crate::agent::types::{PromptFailure, PromptKey};
    match session
        .live()
        .prompt_failures()
        .get(&PromptKey {
            session_id: owner,
            tool_item_id,
        })
        .map(|failure| &**failure)
    {
        Some(PromptFailure::Decision(reason)) => Some(*reason),
        _ => None,
    }
}

#[tokio::test]
async fn a_decision_while_the_response_streams_is_rejected_as_not_waiting() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    let (_call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;

    // The response has not finished, so the gate cannot be decided yet.
    harness.send(Command::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    let session = harness
        .session_until(|session| rejection_of(session, session.id(), shell_id).is_some())
        .await;
    assert_eq!(
        rejection_of(&session, session.id(), shell_id),
        Some(DecisionRejection::NotWaiting)
    );
    assert!(session.live().error().is_none());
}

#[tokio::test]
async fn the_next_submission_prunes_prompt_failures_left_by_a_refused_decision() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    let (_call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    harness.send(Command::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    harness
        .session_until(|session| !session.live().prompt_failures().is_empty())
        .await;

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/help".into(),
    });
    let session = harness
        .session_until(|session| session.live().prompt_failures().is_empty())
        .await;
    assert!(session.live().error().is_none());
}

#[tokio::test]
async fn the_initial_root_snapshot_is_published() {
    use crate::agent::shell_permissions::{ShellPermissions, ShellRules};
    use crate::agent::workspace_scope::WorkspaceScope;
    use crate::auth::{ResolvedAuth, SecretValue};
    use crate::provider::factory::{ProviderPool, build_provider};

    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (runtime, mut view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let session = view.observe();
    let initial = session.clone();
    let id = session.id();
    let root = Arc::new(
        build_provider(
            &crate::config::Config {
                model: crate::config::ModelId::from_legacy(
                    crate::config::ProviderKind::OpenAi,
                    "openai/gpt-6.1-sol",
                ),
                ..crate::config::Config::default()
            },
            &ResolvedAuth::OpenAiApiKey {
                key: SecretValue::from("root"),
            },
            std::path::Path::new("unused"),
        )
        .unwrap(),
    );
    let providers = ProviderPool::new(
        crate::config::OPENAI_API_KEY_PROVIDER,
        root.clone(),
        std::path::PathBuf::from("unused"),
    );
    let (shell_permissions, rule_writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        WorkspaceScope::new(workspace.path().to_path_buf()),
    );
    let (_commands, command_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(agent_task_with_subagents(
        command_rx,
        root,
        providers,
        std::path::PathBuf::from("unused"),
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(ToolRegistry::default()),
        ToolLimits::default(),
        Arc::new(AgentCatalog::default()),
        1,
        shell_permissions,
        rule_writer,
        Arc::default(),
    ));

    // No command is sent and the session has no turns, so only the startup publish can change it.
    let held = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        view.wait_for(|session| !session.same(&initial)),
    )
    .await
    .expect("the startup snapshot is published");
    assert!(held);
    assert_eq!(view.observe().id(), id);
    task.abort();
}

#[tokio::test]
async fn the_session_is_published_when_the_ui_goes_away_mid_tool() {
    let hold = Arc::new(HoldTool::new("hold"));
    let mut harness = LoopHarness::root(
        HoldToolCallProvider(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "call the hold tool".into(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    harness.drop_view();
    hold.release.notify_one();
    let observed = harness
        .run_ended()
        .await
        .expect("the loop exits when the UI drops its view");

    let tool_status = observed.turns().iter().find_map(|turn| match &**turn {
        Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
            crate::agent::types::Item::Tool(tool) if tool.name() == "hold" => Some(tool.status()),
            _ => None,
        }),
        _ => None,
    });
    assert!(
        matches!(tool_status, Some(status) if status != ToolItemStatus::Running),
        "the last published Session shows the settled tool, got {tool_status:?}"
    );
}

/// A streamed token is one change to the Session, so it is one publish: the UI sees one new
/// version per token and the saver is woken once.
#[tokio::test]
async fn each_streamed_delta_is_published_once() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    runtime.update(|session| {
        let id = session
            .create_pending_user_turn(UserMessage::new("hi"))
            .unwrap();
        session.mark_user_turn_ready(id).unwrap();
        session.select_ready_user_turns();
        session.start_assistant_turn().unwrap();
    });
    let mut tools = shell_assembly(Vec::new(), ToolLimits::default());
    let mut work = WorkState::new(Scheduler::new(), false);
    for event in [
        ProviderEvent::TextDelta("a".into()),
        ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("r".into()),
            delta: "b".into(),
        },
    ] {
        let before = view.observe();
        handle_stream_event(&mut runtime, Some(event), &mut tools, &mut work)
            .await
            .unwrap();
        assert!(!before.same(&view.observe()), "the delta is published");
    }
}

/// Argument and hidden-reasoning deltas that stay under the limit leave the Session untouched
/// once the turn is accepted, so they publish nothing.
#[tokio::test]
async fn tool_argument_and_reasoning_text_deltas_under_the_limit_publish_nothing() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    runtime.update(|session| {
        let id = session
            .create_pending_user_turn(UserMessage::new("hi"))
            .unwrap();
        session.mark_user_turn_ready(id).unwrap();
        session.select_ready_user_turns();
        session.start_assistant_turn().unwrap();
    });
    let mut tools = shell_assembly(vec!["shell".into()], ToolLimits::default());
    let mut work = WorkState::new(Scheduler::new(), false);
    handle_stream_event(
        &mut runtime,
        Some(ProviderEvent::ToolCallStarted {
            item_id: "shell-item".into(),
            call_id: "shell-call".into(),
            name: "shell".into(),
        }),
        &mut tools,
        &mut work,
    )
    .await
    .unwrap();
    let published = view.observe();
    for event in [
        ProviderEvent::ToolCallArgumentsDelta {
            item_id: "shell-item".into(),
            delta: r#"{"command""#.into(),
        },
        ProviderEvent::ReasoningTextDelta {
            provider_id: Some("r".into()),
            delta: "thinking".into(),
        },
    ] {
        handle_stream_event(&mut runtime, Some(event), &mut tools, &mut work)
            .await
            .unwrap();
        assert!(
            published.same(&view.observe()),
            "a delta that changes nothing publishes nothing"
        );
    }
}

#[tokio::test]
async fn the_agent_loop_exits_when_the_ui_drops_its_session_view() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    harness.drop_view();

    harness
        .run_ended()
        .await
        .expect("the loop ends cleanly once nothing is watching");
}
