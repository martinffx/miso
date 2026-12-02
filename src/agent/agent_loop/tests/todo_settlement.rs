use super::*;
use crate::agent::types::ItemId;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};
use crate::tool::SchedulerEvent;
use crate::tool::ToolInvocation;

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
    if !apply_certain_decider(session, |s| s.resume_assistant_continuation())
        && !session.has_active_assistant_turn()
    {
        apply_start_assistant_turn(session).unwrap();
    }
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call(call, call, "todo", r#"{"todos":[]}"#)
    })
    .unwrap();
    apply_decider(session, |s| {
        s.prepare_provider_tool(
            id,
            crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
        )
    })
    .unwrap();
    apply_decider(session, |s| s.start_provider_tool_item(id)).unwrap();
    apply_certain_decider(session, |s| s.await_tool_response());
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
    if !apply_certain_decider(session, |s| s.resume_assistant_continuation())
        && !session.has_active_assistant_turn()
    {
        apply_start_assistant_turn(session).unwrap();
    }
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call(call, call, "todo", r#"{"todos":[]}"#)
    })
    .unwrap();
    apply_certain_decider(session, |s| s.await_tool_response());
    id
}

async fn finish_todo(
    session: &mut Session,
    runtime: &mut LiveSession,
    work: &mut Work,
    id: ItemId,
    result: crate::tool::ToolResult,
) -> Result<(), AgentError> {
    runtime.replace_session_for_test(session);
    let settled = work.reduce(
        runtime,
        Some(SchedulerEvent::Finished {
            sequence: 0,
            item_id: id,
            result,
            work: crate::tool::SchedulerWork::ProviderTool,
        }),
    );
    *session = runtime.session().clone();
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
    let mut work = Work::new(
        Scheduler::new(),
        runtime.session(),
        Arc::new(crate::agent::projection::test_registry()),
        ToolLimits::default(),
        None,
    );
    finish_todo(
        &mut session,
        &mut runtime,
        &mut work,
        id,
        todo_success(expected.clone()),
    )
    .await
    .unwrap();
    assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
    runtime.flush().await.unwrap();
    let stored = store.read(session.id()).unwrap().session;
    assert_eq!(stored.todos(), session.todos());
    assert_eq!(
        stored.provider_tool_item(id).unwrap().result(),
        session.provider_tool_item(id).unwrap().result()
    );
    assert_eq!(session_view.observe().todos(), stored.todos());
    assert!(work.may_start(&session));
    let before = session.clone();
    finish_todo(
        &mut session,
        &mut runtime,
        &mut work,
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
    apply_decider(&mut session, |s| {
        s.replace_todos(
            serde_json::from_value(todo_snapshot("previous", "todo")["todos"].clone()).unwrap(),
        )
    })
    .unwrap();
    let before = session.todos().clone();
    let mut work = Work::new(
        Scheduler::new(),
        runtime.session(),
        Arc::new(crate::agent::projection::test_registry()),
        ToolLimits::default(),
        None,
    );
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
        finish_todo(&mut session, &mut runtime, &mut work, id, result)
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
    let mut work = Work::new(
        Scheduler::new(),
        runtime.session(),
        Arc::new(crate::agent::projection::test_registry()),
        ToolLimits::default(),
        None,
    );
    let first = running_todo(&mut session, "first");
    let second = running_todo(&mut session, "second");
    let newer_call = todo_snapshot("second call settled first", "done");
    finish_todo(
        &mut session,
        &mut runtime,
        &mut work,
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
        &mut work,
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
        finish_todo(&mut session, &mut runtime, &mut work, id, todo_success(snapshot.clone())).await.unwrap();
        assert_eq!(serde_json::json!(session.todos()), snapshot["todos"]);
        runtime.flush().await.unwrap();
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
        let mut work = Work::new(
            Scheduler::new(),
            &session,
            Arc::new(crate::agent::projection::test_registry()),
            ToolLimits::default(),
            None,
        );
        work.admit(ToolInvocation::registered(
            0,
            id,
            Arc::new(NotifyingTodo {
                tool: Default::default(),
                completed: std::sync::Mutex::new(Some(completed_tx)),
            }),
            expected.clone(),
        ));
        runtime.replace_session_for_test(&session);
        for _ in 0..2 {
            let event = work.next_event().await;
            assert!(matches!(
                event,
                Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Started { .. })
            ));
            work.reduce(&mut runtime, event).unwrap();
        }
        // Completion is ready, but the Agent has not consumed its terminal event.
        completed_rx.await.unwrap();
        work.drain(&mut runtime).await.unwrap();
        session = runtime.session().clone();
        if new_session {
            session = runtime.begin_new_session(CallSettings::default()).await;
            assert!(session.todos().is_empty());
        } else {
            assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
        }
        runtime.flush().await.unwrap();
        let stored = store.read(original_id).unwrap().session;
        assert_eq!(serde_json::json!(stored.todos()), expected["todos"]);
        assert_eq!(stored.tool_item_status(id), Some(ToolItemStatus::Completed));
    }
}
