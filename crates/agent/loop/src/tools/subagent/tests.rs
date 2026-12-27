use super::*;
use crate::subagents::{ChildEvent, CoordinatorConfig, SubagentCoordinator};
use futures::Stream;
use miso_core::config::ToolLimits;
use miso_core::instructions::InstructionSet;
use miso_core::project::Project;
use miso_core::projection::PromptProjection;
use miso_core::prompt::PromptModeRegistry;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::types::{CallSettings, SessionKind};
use miso_session::SessionStore;
use miso_tools::{SharedAdmission, ToolRegistry};
use std::num::NonZeroUsize;
use std::pin::Pin;
use tokio::sync::{Notify, mpsc};

mod message;

struct HeldProvider(Arc<Notify>, Vec<ProviderEvent>);
impl Provider for HeldProvider {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        self.0.notified().await;
        Box::pin(futures::stream::iter(self.1.clone()))
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    owner: SubagentCoordinator,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    registry: ToolRegistry,
    binding: SharedSpawnBinding,
    store: SessionStore,
    release: Arc<Notify>,
    admission: SharedAdmission,
    item: Uuid,
}
fn fixture(credentials: bool) -> Fixture {
    fixture_with_events(
        credentials,
        vec![
            ProviderEvent::TextDelta("answer".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
    )
}
fn fixture_with_events(credentials: bool, events: Vec<ProviderEvent>) -> Fixture {
    fixture_with_limit(credentials, events, 1)
}
fn fixture_with_limit(credentials: bool, events: Vec<ProviderEvent>, limit: usize) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let release = Arc::new(Notify::new());
    let provider = Arc::new(HeldProvider(release.clone(), events));
    let catalog = AgentCatalog::default();
    let (owner, events) = SubagentCoordinator::start_with(
        CoordinatorConfig {
            env: miso_core::project::ClientEnv::default(),
            models: miso_core::model_catalog::ModelCatalog::empty(),
            delegating_session_id: Uuid::new_v4(),
            store: store.clone(),
            catalog: Arc::new(catalog.clone()),
            limits: ToolLimits::default(),
            admission: admission.clone(),
            max_concurrent: limit,
            shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(),
            auto_approval: None,
        },
        move |_| {
            let provider = provider.clone();
            async move {
                if credentials {
                    Ok(provider)
                } else {
                    Err(miso_core::protocol::AgentError::Config(
                        "credentials unavailable".into(),
                    ))
                }
            }
        },
        miso_session::ChildFeeds::default(),
    );
    let item = Uuid::new_v4();
    let binding = Arc::new(RwLock::new(Some(SpawnBinding {
        handle: owner.handle(),
        context: LaunchContext {
            settings: CallSettings::default(),
            mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
            instructions: InstructionSet::default(),
            tools: Arc::new(ToolRegistry::default()),
        },
        tool_call_ids: HashMap::from([(item, "provider-call-id".into())]),
    })));
    let mut registry = ToolRegistry::default();
    registry
        .register_all(delegation_tools(&catalog, binding.clone()))
        .unwrap();
    Fixture {
        _dir: dir,
        owner,
        events,
        registry,
        binding,
        store,
        release,
        admission,
        item,
    }
}
async fn execute(fixture: &Fixture, args: Value) -> Result<ToolOutput, ToolError> {
    let tool = fixture.registry.lookup("subagent", &args, "code")?;
    let (context, mut runtime) = ToolContext::channel(fixture.item);
    let task = tokio::spawn(async move { tool.execute(args, context).await });
    if let Some(gate) = runtime.requests.recv().await {
        assert!(gate.request.approval.is_none());
        gate.decision.send(Ok(())).unwrap();
    }
    task.await.unwrap()
}
fn start() -> Value {
    json!({"action":"start", "description":"inspect", "prompt":"assignment"})
}
fn id_of(output: &ToolOutput) -> Uuid {
    Uuid::parse_str(
        output.data.as_deref().unwrap()["agent_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn schema_advertises_catalog_and_rejects_per_call_overrides() {
    let f = fixture(true);
    let definition = f
        .registry
        .definitions()
        .find(|d| d.name == "subagent")
        .unwrap();
    assert!(definition.description.contains("general"));
    assert!(definition.description.contains("General-purpose agent"));
    let args = start();
    assert!(f.registry.lookup("subagent", &args, "plan").is_ok());
    for key in [
        "provider",
        "model",
        "tools",
        "system_prompt",
        "reasoning_effort",
    ] {
        let mut args = args.clone();
        args[key] = json!("override");
        assert!(
            f.registry.lookup("subagent", &args, "code").is_err(),
            "{key}"
        );
    }
    for args in [
        json!({"prompt":"task"}),
        json!({"description":"x"}),
        json!({"action":"start", "description":"x", "prompt":""}),
    ] {
        assert!(f.registry.lookup("subagent", &args, "code").is_err());
    }
    assert!(
        f.registry
            .lookup(
                "subagent",
                &json!({"action":"stop", "agent_id":"invalid"}),
                "code"
            )
            .is_err()
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn only_the_subagent_tool_is_offered_and_no_subagent_is() {
    let f = fixture(true);
    assert_eq!(
        f.registry
            .definitions()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["subagent"]
    );
    for old in ["spawn_agent", "stop_agent"] {
        assert!(f.registry.lookup(old, &json!({}), "code").is_err(), "{old}");
    }
    // Whatever an Agent Definition allows, a Subagent is never offered it.
    let allowed = ["spawn_agent", "stop_agent", "subagent"].map(String::from);
    let child = f.registry.for_child("code", Some(&allowed));
    assert_eq!(child.definitions().count(), 0);
    assert!(child.lookup("subagent", &start(), "code").is_err());
    assert_eq!(f.registry.for_child("code", None).definitions().count(), 0);
    f.owner.shutdown().await.unwrap();
}

#[test]
fn an_agent_definition_naming_the_old_tools_is_not_an_error() {
    let definition = miso_core::definitions::AgentDefinition::parse(
        "legacy",
        "---\ndescription: d\ntools: [read, spawn_agent, stop_agent, subagent]\n---\nbody",
    )
    .expect("a tool name nothing offers is not an error");
    assert_eq!(
        definition.tools.as_deref(),
        Some(&["read", "spawn_agent", "stop_agent", "subagent"].map(String::from)[..])
    );
}

#[tokio::test]
async fn an_input_of_another_action_is_refused_naming_the_field() {
    let f = fixture(true);
    let id = Uuid::new_v4();
    for (args, field) in [
        (
            json!({"action":"start", "description":"d", "prompt":"p", "agent_id":id}),
            "agent_id",
        ),
        (
            json!({"action":"message", "agent_id":id, "prompt":"p", "description":"d"}),
            "description",
        ),
        (
            json!({"action":"message", "agent_id":id, "prompt":"p", "agent":"general"}),
            "agent",
        ),
        (
            json!({"action":"stop", "agent_id":id, "prompt":"p"}),
            "prompt",
        ),
        (
            json!({"action":"stop", "agent_id":id, "description":"d"}),
            "description",
        ),
    ] {
        let result = execute(&f, args.clone()).await;
        assert!(
            matches!(&result, Err(ToolError::Failure { code, message })
                if code == "invalid_arguments" && message.contains(&format!("`{field}`"))),
            "{args}: {result:?}"
        );
    }
    assert!(
        f.store
            .children(f.owner.delegating_session_id)
            .unwrap()
            .is_empty()
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_missing_input_or_blank_text_is_refused_before_anything_starts() {
    let f = fixture(true);
    let id = Uuid::new_v4();
    for (args, wanted) in [
        (json!({"action":"start", "prompt":"p"}), "description"),
        (
            json!({"action":"start", "description":"d", "prompt":"  "}),
            "must not be empty",
        ),
        (
            json!({"action":"start", "agent":" ", "description":"d", "prompt":"p"}),
            "must not be empty",
        ),
        (json!({"action":"message", "agent_id":id}), "prompt"),
        (
            json!({"action":"message", "agent_id":id, "prompt":" \n"}),
            "must not be empty",
        ),
        (json!({"action":"stop"}), "agent_id"),
    ] {
        let tool = f.registry.lookup("subagent", &args, "code").unwrap();
        let (context, mut runtime) = ToolContext::channel(f.item);
        let result = tool.execute(args.clone(), context).await;
        assert!(
            matches!(&result, Err(ToolError::Failure { code, message })
                if code == "invalid_arguments" && message.contains(wanted)),
            "{args}: {result:?}"
        );
        assert!(
            runtime.requests.try_recv().is_err(),
            "{args} asked the gate"
        );
    }
    let unknown = f
        .registry
        .lookup("subagent", &json!({"action":"resume"}), "code");
    assert!(
        matches!(&unknown, Err(ToolError::Failure { message, .. }) if message.contains("resume")),
        "an unknown action is refused by name"
    );
    assert!(
        f.store
            .children(f.owner.delegating_session_id)
            .unwrap()
            .is_empty()
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_action_is_offered_in_every_mode_and_asks_for_no_approval() {
    let f = fixture(true);
    let id = Uuid::new_v4();
    for args in [
        start(),
        json!({"action":"message", "agent_id":id, "prompt":"p"}),
        json!({"action":"stop", "agent_id":id}),
    ] {
        for mode in ["code", "plan"] {
            assert!(f.registry.lookup("subagent", &args, mode).is_ok(), "{mode}");
        }
    }
    // `execute` asserts the gate request carries no approval.
    execute(&f, start()).await.unwrap();
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_tool_has_no_shell_action_so_a_command_is_only_ever_the_users() {
    let f = fixture(true);
    for mode in ["code", "plan"] {
        let refused =
            f.registry
                .lookup("subagent", &json!({"action":"shell", "command":"ls"}), mode);
        assert!(
            matches!(&refused, Err(ToolError::Failure { message, .. }) if message.contains("shell")),
            "{mode}: an action named shell is refused"
        );
    }
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn immutable_receipt_precedes_answer_and_persists_originating_call() {
    let mut f = fixture(true);
    let receipt = execute(
        &f,
        json!({"action":"start", "description":"inspect", "prompt":"assignment @file"}),
    )
    .await
    .unwrap();
    let data = receipt.data.as_deref().unwrap();
    assert_eq!(data["agent"], "general");
    assert_eq!(data.as_object().unwrap().len(), 2);
    let id = Uuid::parse_str(data["agent_id"].as_str().unwrap()).unwrap();
    let record = f
        .store
        .read_child(f.owner.delegating_session_id, id)
        .unwrap();
    let metadata = match record.session.kind() {
        SessionKind::Delegated(metadata) => metadata,
        SessionKind::Root { .. } => {
            unreachable!("a start always creates a delegated child")
        }
    };
    assert_eq!(metadata.spawn_tool_call_id, "provider-call-id");
    assert_eq!(metadata.assignment.text, "assignment @file");
    assert!(!metadata.is_settled());
    let original = receipt.clone();
    f.release.notify_one();
    loop {
        if let ChildEvent::Finished {
            child_session_id, ..
        } = f.events.recv().await.unwrap()
        {
            assert_eq!(child_session_id, id);
            break;
        }
    }
    assert_eq!(receipt, original);
    let stopped = execute(&f, json!({"action":"stop", "agent_id":id}))
        .await
        .unwrap();
    assert_eq!(stopped.data.unwrap()["status"], "idle");
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn launch_and_stop_errors_are_common_tool_failures_without_orphans() {
    let f = fixture(true);
    let args = start();
    let mut unknown = args.clone();
    unknown["agent"] = json!("unknown");
    assert!(matches!(
        execute(&f, unknown).await,
        Err(ToolError::Failure { .. })
    ));
    assert!(
        f.store
            .children(f.owner.delegating_session_id)
            .unwrap()
            .is_empty()
    );
    execute(&f, args.clone()).await.unwrap();
    assert!(
        matches!(execute(&f, args.clone()).await, Err(ToolError::Failure { message, .. }) if message.contains("agents.max_concurrent"))
    );
    assert!(matches!(
        execute(&f, json!({"action":"stop", "agent_id":Uuid::new_v4()})).await,
        Err(ToolError::Failure { .. })
    ));
    f.owner.shutdown().await.unwrap();
    let f = fixture(false);
    assert!(
        matches!(execute(&f, args).await, Err(ToolError::Failure { message, .. }) if message.contains("credentials unavailable"))
    );
    assert!(
        f.store
            .children(f.owner.delegating_session_id)
            .unwrap()
            .is_empty()
    );
    f.owner.shutdown().await.unwrap();
}

struct HeldTool {
    definition: ToolDefinition,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}
#[async_trait::async_trait]
impl Tool for HeldTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        context.permission(GateRequest::new(arguments)).await?;
        context.cancellation().begin_commit()?;
        self.entered.notify_one();
        self.release.notified().await;
        Ok("committed".into())
    }
}
fn held_tool(entered: Arc<Notify>, release: Arc<Notify>) -> Arc<dyn Tool> {
    Arc::new(HeldTool {
        definition: ToolDefinition {
            name: "commit".into(),
            description: "held commit".into(),
            parameters: json!({"type":"object"}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        },
        entered,
        release,
    })
}
async fn next(scheduler: &mut miso_tools::Scheduler) -> miso_tools::SchedulerEvent {
    tokio::time::timeout(std::time::Duration::from_secs(2), scheduler.next_event())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn start_and_stop_wait_for_shared_admission() {
    use miso_core::tool::ToolStatus;
    use miso_tools::{Scheduler, SchedulerEvent, ToolInvocation};
    let f = fixture(true);
    let mut blocker = Scheduler::with_shared_admission(f.admission.clone());
    let mut scheduled = Scheduler::with_shared_admission(f.admission.clone());
    let mut child = None;
    for name in ["start", "stop"] {
        let release = Arc::new(Notify::new());
        blocker.admit(ToolInvocation::registered(
            0,
            Uuid::new_v4(),
            held_tool(Arc::new(Notify::new()), release.clone()),
            json!({}),
        ));
        assert!(matches!(
            next(&mut blocker).await,
            SchedulerEvent::Prepared { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = next(&mut blocker).await else {
            panic!("start blocker")
        };
        blocker.acknowledge_started(item_id);
        let args = if name == "start" {
            start()
        } else {
            json!({"action":"stop", "agent_id":child.unwrap()})
        };
        scheduled.admit(ToolInvocation::registered(
            0,
            f.item,
            f.registry.lookup("subagent", &args, "code").unwrap(),
            args,
        ));
        assert!(matches!(
            next(&mut scheduled).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), scheduled.next_event())
                .await
                .is_err()
        );
        if let Some(id) = child {
            f.owner.flush_children().await;
            assert!(
                f.store
                    .read_child(f.owner.delegating_session_id, id)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome()
                    .cloned()
                    .is_none()
            );
        } else {
            assert!(
                f.store
                    .children(f.owner.delegating_session_id)
                    .unwrap()
                    .is_empty()
            );
        }
        release.notify_one();
        assert!(matches!(
            next(&mut blocker).await,
            SchedulerEvent::Finished { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = next(&mut scheduled).await else {
            panic!("start delegation")
        };
        scheduled.acknowledge_started(item_id);
        let SchedulerEvent::Finished { result, .. } = next(&mut scheduled).await else {
            panic!("delegation result")
        };
        assert_eq!(result.status(), ToolStatus::Completed);
        let data = result.output().unwrap().data.clone().unwrap();
        if name == "start" {
            child = Some(Uuid::parse_str(data["agent_id"].as_str().unwrap()).unwrap());
        } else {
            assert_eq!(data["status"], "stopping");
        }
    }
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_returns_while_child_commit_cleanup_is_pending() {
    let mut f = fixture_with_events(
        true,
        vec![
            ProviderEvent::ToolCallStarted {
                item_id: "item".into(),
                call_id: "call".into(),
                name: "commit".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "item".into(),
                arguments: "{}".into(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
    );
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut child_tools = ToolRegistry::default();
    child_tools
        .register(held_tool(entered.clone(), release.clone()))
        .unwrap();
    f.binding.write().unwrap().as_mut().unwrap().context.tools = Arc::new(child_tools);
    let receipt = execute(
        &f,
        json!({"action":"start", "description":"commit", "prompt":"assignment"}),
    )
    .await
    .unwrap();
    let id = id_of(&receipt);
    f.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        execute(&f, json!({"action":"stop", "agent_id":id})),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.data.unwrap()["status"], "stopping");
    f.owner.flush_children().await;
    assert!(
        f.store
            .read_child(f.owner.delegating_session_id, id)
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .outcome()
            .cloned()
            .is_none()
    );
    release.notify_one();
    loop {
        if let ChildEvent::Finished {
            child_session_id, ..
        } = f.events.recv().await.unwrap()
        {
            assert_eq!(child_session_id, id);
            break;
        }
    }
    assert_eq!(
        execute(&f, json!({"action":"stop", "agent_id":id}))
            .await
            .unwrap()
            .data
            .unwrap()["status"],
        "idle"
    );
    f.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_gate_or_missing_call_identity_never_launches() {
    let f = fixture(true);
    let args = start();
    let tool = f.registry.lookup("subagent", &args, "code").unwrap();
    let (context, mut runtime) = ToolContext::channel(f.item);
    let task = tokio::spawn(async move { tool.execute(args, context).await });
    let gate = runtime.requests.recv().await.unwrap();
    runtime.cancellation.cancel();
    drop(gate);
    assert!(matches!(
        task.await.unwrap(),
        Err(ToolError::Cancelled { .. })
    ));
    f.binding
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .tool_call_ids
        .clear();
    assert!(
        matches!(execute(&f, start()).await, Err(ToolError::Failure { code, .. }) if code == "runtime_unavailable")
    );
    assert!(
        f.store
            .children(f.owner.delegating_session_id)
            .unwrap()
            .is_empty()
    );
    f.owner.shutdown().await.unwrap();
}
