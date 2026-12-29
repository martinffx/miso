use super::*;

#[tokio::test]
async fn complete_tool_loop_reads_writes_and_edits_in_an_isolated_workspace() {
    let observations = ProviderObservations::default();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("source.txt"), "original\n").unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read_1".to_string(),
                    call_id: "call_read".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "read_1".to_string(),
                    arguments: r#"{"path":"source.txt"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "write_1".to_string(),
                    call_id: "call_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "write_1".to_string(),
                    arguments: r#"{"path":"generated.txt","content":"before\n"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "edit_1".to_string(),
                    call_id: "call_edit".to_string(),
                    name: "edit".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "edit_1".to_string(),
                    arguments:
                        r#"{"path":"generated.txt","old_string":"before","new_string":"after"}"#
                            .to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "escape_1".to_string(),
                    call_id: "call_escape".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "escape_1".to_string(),
                    arguments: r#"{"path":"../outside.txt","content":"blocked"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("complete".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            PathBuf::from(workspace.path()),
            ToolLimits::default(),
        )
    }));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "update files".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("complete")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        fs::read_to_string(workspace.path().join("generated.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[
            vec![
                "read", "write", "edit", "shell", "skill", "todo", "question", "plan"
            ],
            vec![
                "read", "write", "edit", "shell", "skill", "todo", "question", "plan"
            ],
        ]
    );
    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 4);
    assert!(
        tools
            .iter()
            .take(3)
            .all(|tool| tool.status() == ToolItemStatus::Completed)
    );
    assert_eq!(tools[0].output(), Some("1: original"));
    let stored = store.read(session.id()).unwrap().session;
    let stored_edit = provider_tool_items(&stored.turns()[1])[2]
        .result()
        .and_then(|result| miso_core::tool::FileDiff::from_output(result.output()?));
    assert_eq!(
        stored_edit.unwrap().diff,
        "@@ -1 +1 @@\n-before\n+after",
        "the Session Log keeps what the edit changed"
    );
    assert_eq!(tools[3].status(), ToolItemStatus::Failed);
    assert_eq!(tools[3].result().unwrap().code(), Some("outside_workspace"));
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id: read_call, name: read_name, .. },
            PromptTurn::ToolOutput { call_id: read_output, .. },
            PromptTurn::ToolCall { call_id: write_call, name: write_name, .. },
            PromptTurn::ToolOutput { call_id: write_output, .. },
            PromptTurn::ToolCall { call_id: edit_call, name: edit_name, .. },
            PromptTurn::ToolOutput { call_id: edit_output, .. },
            PromptTurn::ToolCall { call_id: escape_call, name: escape_name, .. },
            PromptTurn::ToolOutput { call_id: escape_output, .. },
        ] if content == "update files"
            && read_call == "call_read"
            && read_name == "read"
            && read_output == "call_read"
            && write_call == "call_write"
            && write_name == "write"
            && write_output == "call_write"
            && edit_call == "call_edit"
            && edit_name == "edit"
            && edit_output == "call_edit"
            && escape_call == "call_escape"
            && escape_name == "write"
            && escape_output == "call_escape"
    ));
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(provider_tool_items(&persisted.session.turns()[1]).len(), 4);
}
