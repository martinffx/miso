use super::*;

// Keep these tests at the Agent boundary while using the real store and shell runtime.
pub(crate) struct ShellTestAgent {
    pub(crate) commands: tokio::sync::mpsc::UnboundedSender<Command>,
    pub(crate) task: tokio::task::JoinHandle<Result<(), AgentError>>,
    pub(crate) observations: ProviderObservations,
    /// What the loop publishes.
    pub(crate) view: SessionView,
}

impl ShellTestAgent {
    pub(crate) fn start(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
    ) -> Self {
        Self::start_with_limits(store, workspace, mode, scripts, ToolLimits::default())
    }

    pub(crate) fn start_with_limits(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
        limits: ToolLimits,
    ) -> Self {
        Self::start_with_skills(store, workspace, mode, scripts, limits, Arc::default())
    }

    pub(crate) fn start_with_skills(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
        limits: ToolLimits,
        skills: Arc<miso::skills::SkillCatalog>,
    ) -> Self {
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let observations = ProviderObservations::default();
        let (runtime, view) = LiveSession::start_mode(store.clone(), mode).unwrap();
        track_flush(store, &runtime);
        remember_view(&view);
        let session = view.observe();
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_skills(
            command_rx,
            ScriptedProvider::new(scripts, observations.clone()),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            InstructionSet::default(),
            workspace.to_path_buf(),
            PathBuf::from("/bin/sh"),
            limits,
            skills,
        ));
        Self {
            commands,
            task,
            observations,
            view,
        }
    }

    pub(crate) async fn assert_no_execution(&self, marker: &Path) {
        let baseline = error_baseline();
        // Observe an idle interval, rather than checking a file before a spawned task can run.
        let mut view = self.view.clone();
        let idle = tokio::time::timeout(std::time::Duration::from_millis(100), async {
            loop {
                let session = view.observe();
                assert_no_new_error(&baseline, &session);
                for turn in session.turns() {
                    assert!(
                        provider_tool_items(turn).iter().all(|tool| {
                            !matches!(
                                tool.status(),
                                ToolItemStatus::Running | ToolItemStatus::Completed
                            )
                        }),
                        "an unauthorized call started"
                    );
                }
                assert!(
                    view.wait_for(|next| !next.same(&session)).await,
                    "agent stopped before the negative execution check"
                );
            }
        })
        .await;
        assert!(idle.is_err());
        assert!(
            !marker.exists(),
            "an unauthorized command produced a side effect"
        );
    }

    pub(crate) async fn shutdown(self) {
        self.commands.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), self.task)
            .await
            .expect("agent did not shut down")
            .unwrap()
            .unwrap();
    }
}

pub(crate) fn shell_calls(calls: &[(&str, &str)]) -> StreamScript {
    let mut events = Vec::new();
    for (id, command) in calls {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: (*id).to_string(),
            call_id: format!("call_{id}"),
            name: "shell".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: (*id).to_string(),
            arguments: serde_json::json!({"command": command, "timeout_ms": 5000}).to_string(),
        });
    }
    events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    StreamScript::Finite(events)
}

pub(crate) async fn wait_for_shell_output(tool_item_id: ItemId) -> Vec<ShellOutputChunk> {
    let published = wait_for_published(2_000, |session| {
        session
            .live()
            .tool_progress()
            .get(&tool_item_id)
            .is_some_and(|progress| {
                progress
                    .data
                    .as_ref()
                    .is_some_and(|data| data.get("chunks").is_some())
            })
    })
    .await;
    let progress = &published.live().tool_progress()[&tool_item_id];
    serde_json::from_value(progress.data.as_ref().unwrap()["chunks"].clone()).unwrap()
}
