use super::*;

#[tokio::test]
async fn provider_receives_composed_instruction_context_without_session_history() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let instructions = InstructionSet::new(vec![
        InstructionFile::new(
            InstructionScope::Local,
            "src/AGENTS.md",
            "local instruction",
        ),
        InstructionFile::new(
            InstructionScope::RepositoryRoot,
            "AGENTS.md",
            "repo instruction",
        ),
        InstructionFile::new(InstructionScope::Global, "AGENTS.md", "global instruction"),
    ]);

    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        prompt_modes: mode_registry(),
        instructions,
        ..workspace_config(
            cmd_rx,
            provider,
            session,
            runtime,
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    }));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        if !session.turns().is_empty() {
            assert_instruction_free_snapshot(session);
        }
        session.turns().len() == 2
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &[concat!(
            "code system\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n\n",
            "## Instruction File: repository root - AGENTS.md\n\n",
            "repo instruction\n",
            "## End Instruction File: repository root - AGENTS.md\n\n",
            "## Instruction File: local - src/AGENTS.md\n\n",
            "local instruction\n",
            "## End Instruction File: local - src/AGENTS.md\n"
        )
        .to_string()]
    );
    assert_instruction_free_snapshot(&session);
    assert_instruction_free_snapshot(&last_published());
}

fn assert_instruction_free_snapshot(session: &Session) {
    let json = serde_json::to_string(session).unwrap();
    assert!(json.contains("first"));
    assert!(!json.contains("global instruction"));
    assert!(!json.contains("repo instruction"));
    assert!(!json.contains("local instruction"));
    assert!(!json.contains("Instruction File"));
    assert!(!json.contains("AGENTS.md"));
    assert!(!json.contains("repository root"));
}
