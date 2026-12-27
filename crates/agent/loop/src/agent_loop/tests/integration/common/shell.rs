use super::*;

// Keep these tests at the Agent boundary while using the real store and shell runtime.
pub(crate) struct ShellTestAgent {
    pub(crate) commands: RootCommands,
    pub(crate) task: tokio::task::JoinHandle<Result<Session, AgentError>>,
    pub(crate) observations: ProviderObservations,
    /// The Feed a Client follows to see what the loop publishes.
    pub(crate) feed: FeedHandle,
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
        skills: Arc<miso_core::skills::SkillCatalog>,
    ) -> Self {
        Self::start_in_mode(store, workspace, mode, None, scripts, limits, skills)
    }

    /// A new Session in the `plan` Mode.
    pub(crate) fn start_in_plan_mode(
        store: &SessionStore,
        workspace: &Path,
        scripts: Vec<StreamScript>,
    ) -> Self {
        Self::start_in_mode(
            store,
            workspace,
            StartupSessionMode::New,
            Some("plan"),
            scripts,
            ToolLimits::default(),
            Arc::default(),
        )
    }

    fn start_in_mode(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        mode_id: Option<&str>,
        scripts: Vec<StreamScript>,
        limits: ToolLimits,
        skills: Arc<miso_core::skills::SkillCatalog>,
    ) -> Self {
        let observations = ProviderObservations::default();
        let runtime = LiveSession::start_mode(store.clone(), mode).unwrap();
        let (commands, command_rx) = root_channel(runtime.session().id());
        track_flush(store, &runtime);
        let feed = runtime.feed_handle();
        remember_feed(feed.clone());
        let config = sh_workspace_config(
            command_rx,
            ScriptedProvider::new(scripts, observations.clone()),
            runtime,
            workspace.to_path_buf(),
            limits,
            skills,
        );
        let config = match mode_id {
            Some(mode_id) => LoopConfig {
                prompt_modes: mode_registry(),
                mode_id: mode_id.to_string(),
                ..config
            },
            None => config,
        };
        let task = tokio::spawn(run_agent_loop(config));
        Self {
            commands,
            task,
            observations,
            feed,
        }
    }

    pub(crate) async fn assert_no_execution(&self, marker: &Path) {
        let baseline = error_baseline();
        // Observe an idle interval, rather than checking a file before a spawned task can run.
        let mut follower = Follower::attach(self.feed.clone());
        let idle = tokio::time::timeout(std::time::Duration::from_millis(100), async {
            loop {
                let session = follower.session();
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
                follower.session_until(|next| !next.same(&session)).await;
            }
        })
        .await;
        assert!(idle.is_err());
        assert!(
            !marker.exists(),
            "an unauthorized command produced a side effect"
        );
    }

    /// The Session a Client attaching now sees.
    pub(crate) fn published(&self) -> Session {
        published_on(&self.feed)
    }

    pub(crate) async fn shutdown(self) {
        self.commands.send_command(Command::Shutdown).unwrap();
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
