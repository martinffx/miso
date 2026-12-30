use super::*;

#[tokio::test]
async fn approved_shell_call_executes_then_starts_native_continuation() {
    let observations = ProviderObservations::default();
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    // The call prints its output and then waits for the gate file, so it is still Running with
    // its live output published until this test releases it: a wait cannot miss the output.
    // The command runs in the workspace, so it names the gate relative: no workspace path reaches
    // the shell, and a path with spaces or metacharacters cannot break it.
    let gate = workspace.path().join("release");
    let command = "printf shell-ok; while [ ! -f release ]; do sleep 0.01; done".to_string();
    let arguments = serde_json::json!({"timeout_ms": 120_000, "command": command}).to_string();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell_1".to_string(),
                    call_id: "call_shell".to_string(),
                    name: "shell".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments: arguments.clone(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments: arguments.clone(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let store = session_store(state.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        ..sh_workspace_config(
            cmd_rx,
            provider,
            runtime,
            workspace.path().to_path_buf(),
            ToolLimits::default(),
            Default::default(),
        )
    }));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run command".into(),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();
    let approval = WaitingApprovals::from_session(&awaiting).expect("the call is waiting");
    assert_eq!(
        approval.calls[0].request.details["workspace_root"],
        workspace.path().display().to_string()
    );
    assert_eq!(approval.calls[0].request.details["shell"], "/bin/sh");
    assert_eq!(approval.calls.len(), 1);
    assert_eq!(approval.calls[0].tool_item_id, tool_item_id);
    assert_eq!(approval.calls[0].request.details["command"], command);
    assert_eq!(approval.calls[0].request.details["timeout_ms"], 120_000);

    cmd_tx
        .send(Action::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();

    let live_output = wait_for_shell_output(tool_item_id).await;
    assert!(
        live_output
            .iter()
            .any(|chunk| matches!(chunk, ShellOutputChunk::Stdout(output) if output == "shell-ok"))
    );
    fs::write(&gate, "go").unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;

    // Taken before shutdown: the Shutdown drain clears progress unconditionally.
    let settled = attached_now();
    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    assert!(
        settled.live().tool_progress().is_empty(),
        "progress is pruned when the tool settles"
    );
    let tool = &provider_tool_items(&session.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Completed);
    assert_eq!(tool.input(), arguments);
    assert_eq!(
        tool.result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["stdout"],
        "shell-ok"
    );
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id, name, .. },
            PromptTurn::ToolOutput { call_id: output_call_id, .. },
        ] if content == "run command"
            && call_id == "call_shell"
            && name == "shell"
            && output_call_id == "call_shell"
    ));

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    flush_store(&store).await;
    let restored_runtime =
        LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let restored = published_on(&restored_runtime.feed_handle());
    let persisted_tool = &provider_tool_items(&persisted.session.turns()[1])[0];
    let restored_tool = &provider_tool_items(&restored.turns()[1])[0];
    assert_eq!(persisted_tool, restored_tool);
    assert_eq!(restored_tool.status(), ToolItemStatus::Completed);
}

#[tokio::test]
async fn duplicate_shell_completions_keep_first_arguments_without_user_errors() {
    let observations = ProviderObservations::default();
    let mut events = Vec::new();
    for (id, command) in [
        ("first", "printf first >> executions.txt"),
        ("valid", "printf shell-ok; printf shell-error >&2; exit 7"),
    ] {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: id.to_string(),
            call_id: format!("call_{id}"),
            name: "shell".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: id.to_string(),
            arguments: serde_json::json!({"command": command}).to_string(),
        });
    }
    events.push(ProviderEvent::ToolCallArgumentsDone {
        item_id: "first".to_string(),
        arguments: r#"{"command":"printf replaced >> executions.txt"}"#.to_string(),
    });
    events.push(ProviderEvent::ToolCallArgumentsDone {
        item_id: "first".into(),
        arguments: serde_json::json!({"command":"printf first >> executions.txt"}).to_string(),
    });
    events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(events),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        ..sh_workspace_config(
            cmd_rx,
            provider,
            runtime,
            workspace.path().to_path_buf(),
            ToolLimits::default(),
            Default::default(),
        )
    }));
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    assert_eq!(waiting.calls.len(), 2);
    assert_eq!(
        waiting.calls[0].request.details["command"],
        "printf first >> executions.txt"
    );
    cmd_tx
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    assert_eq!(
        waiting.calls[1].request.details["command"],
        "printf shell-ok; printf shell-error >&2; exit 7"
    );
    cmd_tx
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[1].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(tools[1].status(), ToolItemStatus::Completed);
    assert_eq!(
        tools[1]
            .result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["stdout"],
        "shell-ok"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("executions.txt")).unwrap(),
        "first"
    );
    flush_store(&store).await;
    let stored = store.read(session.id()).unwrap();
    assert_eq!(provider_tool_items(&stored.session.turns()[1]), tools);
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let outputs = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(outputs, ["call_first", "call_valid"]);
    let result = tools[1].result().unwrap().output().unwrap();
    let data = result.data.as_ref().unwrap();
    assert_eq!(data["stderr"], "shell-error");
    assert_eq!(data["exit_code"], 7);
    let projected = prompts[1]
        .iter()
        .find_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } if call_id == "call_valid" => Some(output),
            _ => None,
        })
        .unwrap();
    // The model reads the result as text; the stored result is unchanged.
    assert_eq!(
        projected,
        "exit code: 7\nstdout:\nshell-ok\nstderr:\nshell-error"
    );
}
