use super::*;

struct ObservedChild(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
struct ObservedStream(Arc<tokio::sync::Notify>);
impl futures::Stream for ObservedStream {
    type Item = ProviderEvent;
    fn poll_next(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<ProviderEvent>> {
        std::task::Poll::Pending
    }
}
impl Drop for ObservedStream {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}
impl Provider for ObservedChild {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.1.notify_one();
        Box::pin(ObservedStream(self.0.clone()))
    }
}
#[tokio::test]
async fn root_cancel_reaches_children_before_root_committing_tool_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = session_view.observe();
    let root = session.id();
    let catalog = Arc::new(AgentCatalog::default());
    let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let child_dropped = Arc::new(tokio::sync::Notify::new());
    let child_started = Arc::new(tokio::sync::Notify::new());
    let child_provider = Arc::new(ObservedChild(child_dropped.clone(), child_started.clone()));
    let factory_catalog = catalog.clone();
    let factory_admission = admission.clone();
    let children = RootSubagents::new(
        root,
        Box::new(move |id| {
            let provider = child_provider.clone();
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    delegating_session_id: id,
                    store: store.clone(),
                    catalog: factory_catalog.clone(),
                    limits: ToolLimits::default(),
                    admission: factory_admission.clone(),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                },
                move |_| {
                    let provider = provider.clone();
                    async move { Ok(provider) }
                },
            )
        }),
    );
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut registry = ToolRegistry::default();
    registry
        .register(Arc::new(CommitTool {
            definition: crate::tool::ToolDefinition {
                name: "commit".into(),
                description: "test".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: crate::tool::ToolEligibility::AllModes,
                scope: crate::tool::ToolScope::AllSessions,
            },
            entered: entered.clone(),
            release: release.clone(),
        }))
        .unwrap();
    registry
        .register_all(delegation_tools(&catalog, children.binding()))
        .unwrap();
    let (commands, input) = mpsc::unbounded_channel();
    commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "delegate".into(),
        })
        .unwrap();
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        commands: input,
        provider: RootProvider(AtomicUsize::new(0), true),
        settings: CallSettings::default(),
        session,
        live: runtime,
        prompt_modes: PromptModeRegistry::built_in(),
        mode_id: "code".into(),
        instructions: InstructionSet::default(),
        registry: Arc::new(registry),
        limits: ToolLimits::default(),
        skills: Arc::default(),
        wiring: LoopWiring {
            admission: Some(admission),
            catalog: Some(catalog),
            subagents: Some(children),
            rules: crate::agent::shell_permissions::LoopRules::None,
            ..LoopWiring::default()
        },
    }));
    tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), child_started.notified())
        .await
        .unwrap();
    commands.send(Command::Cancel).unwrap();
    let cancelled =
        tokio::time::timeout(std::time::Duration::from_secs(1), child_dropped.notified()).await;
    assert!(!run.is_finished());
    release.notify_one();
    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        cancelled.is_ok(),
        "child cancellation waited for root commit cleanup"
    );
}
#[tokio::test]
async fn a_late_child_version_from_a_root_the_loop_has_left_is_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut live, _view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let first = live.session().id();
    let late = ChildEvent::Session {
        delegating_session_id: first,
        session: terminal_child(
            first,
            RunOutcome::Completed {
                response: "r".into(),
            },
        ),
    };
    let current = ChildEvent::Session {
        delegating_session_id: first,
        session: terminal_child(
            first,
            RunOutcome::Completed {
                response: "r".into(),
            },
        ),
    };
    forward_child_event(current, &mut live, &LoopRules::None).unwrap();
    assert_eq!(live.session().live().children().len(), 1);

    live.begin_new_session(CallSettings::default());
    assert!(live.session().live().children().is_empty());
    forward_child_event(late, &mut live, &LoopRules::None).unwrap();

    assert!(live.session().live().children().is_empty());
    assert_ne!(live.session().id(), first);
}

#[tokio::test]
async fn a_finished_child_is_listed_and_its_result_imported_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut live, _view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let root = live.session().id();
    let child = terminal_child(
        root,
        RunOutcome::Completed {
            response: "answer".into(),
        },
    );
    let finished = || ChildEvent::Finished {
        delegating_session_id: root,
        child_session_id: child.id(),
        result: Ok(child.clone()),
    };

    let first = forward_child_event(finished(), &mut live, &LoopRules::None).unwrap();
    let again = forward_child_event(finished(), &mut live, &LoopRules::None).unwrap();

    assert!(first, "the first delivery wakes the root");
    assert!(!again, "a repeated delivery does not");
    let delivered = live
        .session()
        .turns()
        .iter()
        .filter(|turn| matches!(&***turn, Turn::DelegatedResult(_)))
        .count();
    assert_eq!(delivered, 1);
    assert_eq!(live.session().live().children().len(), 1);
}
