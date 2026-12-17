use crate::agent::definitions::AgentCatalog;
use crate::agent::subagents::{LaunchContext, SpawnRequest, StopStatus, SubagentHandle};
use crate::agent::types::{ItemId, RunOutcome};
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Refreshed by the owning root loop; tools copy this only after execution admission.
#[derive(Clone)]
pub(crate) struct SpawnBinding {
    pub handle: SubagentHandle,
    pub context: LaunchContext,
    pub tool_call_ids: HashMap<ItemId, String>,
}
pub(crate) type SharedSpawnBinding = Arc<RwLock<Option<SpawnBinding>>>;

pub(crate) fn delegation_tools(
    catalog: &AgentCatalog,
    binding: SharedSpawnBinding,
) -> Vec<Arc<dyn Tool>> {
    let agents = catalog
        .definitions()
        .map(|agent| format!("{}: {}", agent.name, agent.description))
        .collect::<Vec<_>>()
        .join("\n");
    vec![
        Arc::new(DelegationTool { definition: ToolDefinition {
            name: "spawn_agent".into(),
            description: format!("Start one asynchronous assignment in a child agent. Returns a receipt immediately; its result arrives separately. The prompt is assignment data, not system instructions. Available agents:\n{agents}"),
            parameters: json!({"type":"object", "properties": {
                "agent":{"type":"string", "minLength":1, "default":"general"},
                "description":{"type":"string", "minLength":1},
                "prompt":{"type":"string", "minLength":1}
            }, "required":["description","prompt"], "additionalProperties":false}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::RootOnly,
        }, binding: binding.clone() }),
        Arc::new(DelegationTool { definition: ToolDefinition {
            name: "stop_agent".into(),
            description: "Request cancellation of an owned child agent. Returns current status immediately without waiting for cleanup; stopping a terminal child is idempotent.".into(),
            parameters: json!({"type":"object", "properties": {
                "agent_id":{"type":"string", "pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"}
            }, "required":["agent_id"], "additionalProperties":false}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::RootOnly,
        }, binding }),
    ]
}

struct DelegationTool {
    definition: ToolDefinition,
    binding: SharedSpawnBinding,
}

#[async_trait::async_trait]
impl Tool for DelegationTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let spawn = if self.definition.name == "spawn_agent" {
            let input: SpawnInput =
                serde_json::from_value(arguments.clone()).map_err(invalid_arguments)?;
            if input.agent.trim().is_empty()
                || input.description.trim().is_empty()
                || input.prompt.trim().is_empty()
            {
                return Err(ToolError::failure(
                    "invalid_arguments",
                    "agent, description and prompt must not be empty",
                ));
            }
            Some(input)
        } else {
            None
        };
        let stop = if spawn.is_none() {
            Some(
                serde_json::from_value::<StopInput>(arguments.clone())
                    .map_err(invalid_arguments)?,
            )
        } else {
            None
        };
        context.permission(GateRequest::new(arguments)).await?;
        let binding = self
            .binding
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .ok_or_else(|| {
                ToolError::failure("runtime_unavailable", "subagent coordinator is unavailable")
            })?;
        let data = if let Some(input) = spawn {
            let call_id = binding
                .tool_call_ids
                .get(&context.item_id)
                .cloned()
                .ok_or_else(|| {
                    ToolError::failure(
                        "runtime_unavailable",
                        "originating tool call is unavailable",
                    )
                })?;
            let launch = binding.handle.spawn(
                SpawnRequest {
                    definition: input.agent,
                    assignment: input.prompt,
                    label: input.description,
                    spawn_tool_call_id: call_id,
                },
                binding.context,
            );
            let receipt = tokio::select! {
                biased;
                _ = context.cancelled() => return Err(ToolError::cancelled()),
                result = launch => result.map_err(|error| ToolError::failure("subagent_error", error.to_string()))?,
            };
            json!({"agent_id":receipt.child_session_id, "agent":receipt.definition})
        } else {
            let id = stop.expect("stop input parsed").agent_id;
            let status = binding
                .handle
                .stop(id)
                .await
                .map_err(|error| ToolError::failure("subagent_error", error.to_string()))?;
            let status = match status {
                StopStatus::Cancelling => "cancelling",
                StopStatus::Terminal(RunOutcome::Completed { .. }) => "completed",
                StopStatus::Terminal(RunOutcome::Failed { .. }) => "failed",
                StopStatus::Terminal(RunOutcome::Cancelled { .. }) => "cancelled",
                StopStatus::Terminal(RunOutcome::Interrupted { .. }) => "interrupted",
            };
            json!({"agent_id":id, "status":status})
        };
        Ok(ToolOutput {
            data: Some(Box::new(data)),
            ..ToolOutput::default()
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpawnInput {
    #[serde(default = "general")]
    agent: String,
    description: String,
    prompt: String,
}
fn general() -> String {
    "general".into()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopInput {
    agent_id: Uuid,
}
fn invalid_arguments(error: serde_json::Error) -> ToolError {
    ToolError::failure("invalid_arguments", error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::projection::PromptProjection;
    use crate::agent::subagents::{ChildEvent, CoordinatorConfig, SubagentCoordinator};
    use crate::agent::types::{CallSettings, SessionKind};
    use crate::config::ToolLimits;
    use crate::instructions::InstructionSet;
    use crate::project::Project;
    use crate::prompt::PromptModeRegistry;
    use crate::provider::trait_def::Provider;
    use crate::provider::types::{ProviderEvent, StopReason};
    use crate::session_store::SessionStore;
    use crate::tool::{SharedAdmission, ToolRegistry};
    use futures::Stream;
    use std::num::NonZeroUsize;
    use std::pin::Pin;
    use tokio::sync::{Notify, mpsc};

    struct HeldProvider(Arc<Notify>, Vec<ProviderEvent>);
    impl Provider for HeldProvider {
        async fn stream(
            &self,
            _: &crate::provider::types::CallScope,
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
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let release = Arc::new(Notify::new());
        let provider = Arc::new(HeldProvider(release.clone(), events));
        let catalog = AgentCatalog::default();
        let (owner, events) = SubagentCoordinator::start_with(
            CoordinatorConfig {
                env: crate::project::ClientEnv::default(),
                models: crate::model_catalog::ModelCatalog::empty(),
                delegating_session_id: Uuid::new_v4(),
                store: store.clone(),
                catalog: Arc::new(catalog.clone()),
                limits: ToolLimits::default(),
                admission: admission.clone(),
                max_concurrent: 1,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                auto_approval: None,
            },
            move |_| {
                let provider = provider.clone();
                async move {
                    if credentials {
                        Ok(provider)
                    } else {
                        Err(crate::agent::protocol::AgentError::Config(
                            "credentials unavailable".into(),
                        ))
                    }
                }
            },
            crate::agent::live_session::attach::ChildFeeds::default(),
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
    async fn execute(fixture: &Fixture, name: &str, args: Value) -> Result<ToolOutput, ToolError> {
        let tool = fixture.registry.lookup(name, &args, "code")?;
        let (context, mut runtime) = ToolContext::channel(fixture.item);
        let task = tokio::spawn(async move { tool.execute(args, context).await });
        if let Some(gate) = runtime.requests.recv().await {
            assert!(gate.request.approval.is_none());
            gate.decision.send(Ok(())).unwrap();
        }
        task.await.unwrap()
    }

    #[tokio::test]
    async fn schema_advertises_catalog_and_rejects_per_call_overrides() {
        let f = fixture(true);
        let definition = f
            .registry
            .definitions()
            .find(|d| d.name == "spawn_agent")
            .unwrap();
        assert!(definition.description.contains("general"));
        assert!(definition.description.contains("General-purpose agent"));
        let args = json!({"description":"inspect", "prompt":"assignment"});
        assert!(f.registry.lookup("spawn_agent", &args, "plan").is_ok());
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
                f.registry.lookup("spawn_agent", &args, "code").is_err(),
                "{key}"
            );
        }
        for args in [
            json!({"prompt":"task"}),
            json!({"description":"x"}),
            json!({"description":"x", "prompt":""}),
        ] {
            assert!(f.registry.lookup("spawn_agent", &args, "code").is_err());
        }
        assert!(
            f.registry
                .lookup("stop_agent", &json!({"agent_id":"invalid"}), "code")
                .is_err()
        );
        let child = f
            .registry
            .for_child("code", Some(&["spawn_agent".into(), "stop_agent".into()]));
        assert_eq!(child.definitions().count(), 0);
        assert!(child.lookup("spawn_agent", &args, "code").is_err());
        f.owner.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn immutable_receipt_precedes_answer_and_persists_originating_call() {
        let mut f = fixture(true);
        let receipt = execute(
            &f,
            "spawn_agent",
            json!({"description":"inspect", "prompt":"assignment @file"}),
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
                unreachable!("spawn_agent always creates a delegated child")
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
        let stopped = execute(&f, "stop_agent", json!({"agent_id":id}))
            .await
            .unwrap();
        assert_eq!(stopped.data.unwrap()["status"], "completed");
        f.owner.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn launch_and_stop_errors_are_common_tool_failures_without_orphans() {
        let f = fixture(true);
        let args = json!({"description":"inspect", "prompt":"assignment"});
        let mut unknown = args.clone();
        unknown["agent"] = json!("unknown");
        assert!(matches!(
            execute(&f, "spawn_agent", unknown).await,
            Err(ToolError::Failure { .. })
        ));
        assert!(
            f.store
                .children(f.owner.delegating_session_id)
                .unwrap()
                .is_empty()
        );
        execute(&f, "spawn_agent", args.clone()).await.unwrap();
        assert!(
            matches!(execute(&f, "spawn_agent", args.clone()).await, Err(ToolError::Failure { message, .. }) if message.contains("maximum concurrent"))
        );
        assert!(matches!(
            execute(&f, "stop_agent", json!({"agent_id":Uuid::new_v4()})).await,
            Err(ToolError::Failure { .. })
        ));
        f.owner.shutdown().await.unwrap();
        let f = fixture(false);
        assert!(
            matches!(execute(&f, "spawn_agent", args).await, Err(ToolError::Failure { message, .. }) if message.contains("credentials unavailable"))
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
            context.cancellation.begin_commit()?;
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
    async fn next(scheduler: &mut crate::tool::Scheduler) -> crate::tool::SchedulerEvent {
        tokio::time::timeout(std::time::Duration::from_secs(2), scheduler.next_event())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn spawn_and_stop_wait_for_shared_admission() {
        use crate::tool::{Scheduler, SchedulerEvent, ToolInvocation, ToolStatus};
        let f = fixture(true);
        let mut blocker = Scheduler::with_shared_admission(f.admission.clone());
        let mut scheduled = Scheduler::with_shared_admission(f.admission.clone());
        let mut child = None;
        for name in ["spawn_agent", "stop_agent"] {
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
            let args = if name == "spawn_agent" {
                json!({"description":"inspect", "prompt":"assignment"})
            } else {
                json!({"agent_id":child.unwrap()})
            };
            scheduled.admit(ToolInvocation::registered(
                0,
                f.item,
                f.registry.lookup(name, &args, "code").unwrap(),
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
            if name == "spawn_agent" {
                child = Some(Uuid::parse_str(data["agent_id"].as_str().unwrap()).unwrap());
            } else {
                assert_eq!(data["status"], "cancelling");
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
            "spawn_agent",
            json!({"description":"commit", "prompt":"assignment"}),
        )
        .await
        .unwrap();
        let id = Uuid::parse_str(receipt.data.unwrap()["agent_id"].as_str().unwrap()).unwrap();
        f.release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            execute(&f, "stop_agent", json!({"agent_id":id})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.data.unwrap()["status"], "cancelling");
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
            execute(&f, "stop_agent", json!({"agent_id":id}))
                .await
                .unwrap()
                .data
                .unwrap()["status"],
            "cancelled"
        );
        f.owner.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_gate_or_missing_call_identity_never_launches() {
        let f = fixture(true);
        let args = json!({"description":"inspect", "prompt":"assignment"});
        let tool = f.registry.lookup("spawn_agent", &args, "code").unwrap();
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
            matches!(execute(&f, "spawn_agent", json!({"description":"inspect", "prompt":"assignment"})).await, Err(ToolError::Failure { code, .. }) if code == "runtime_unavailable")
        );
        assert!(
            f.store
                .children(f.owner.delegating_session_id)
                .unwrap()
                .is_empty()
        );
        f.owner.shutdown().await.unwrap();
    }
}
