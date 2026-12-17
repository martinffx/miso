use super::*;
use crate::agent::subagents::{LaunchContext, SpawnRequest, SubagentHandle};
use crate::instructions::InstructionSet;
use crate::provider::types::ProviderEvent;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

/// A child provider whose first call issues the `commit` tool call and whose later calls never
/// answer.
struct CommittingChild(AtomicUsize);
impl Provider for CommittingChild {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
            return Box::pin(futures::stream::pending());
        }
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "commit-item".into(),
                call_id: "commit-call".into(),
                name: "commit".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "commit-item".into(),
                arguments: "{}".into(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]))
    }
}

/// A child's Cancel drains a committing tool, so the request holds its commits until the tool
/// finishes: the child's Feed shows the Session before them. The root's decision to close reads
/// the child's copy, which is folded from that Feed, and must not close while the child is still
/// committing.
#[tokio::test]
async fn a_root_does_not_close_while_a_childs_request_holds_commits() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let root = runtime.session().id();
    let catalog = Arc::new(AgentCatalog::default());
    let spawner: Arc<Mutex<Option<SubagentHandle>>> = Arc::default();
    let factory_slot = spawner.clone();
    let children = RootSubagents::new(
        root,
        Box::new(move |id| {
            let (owner, events) = SubagentCoordinator::start_with(
                CoordinatorConfig {
                    env: crate::project::ClientEnv::default(),
                    models: crate::model_catalog::ModelCatalog::empty(),
                    delegating_session_id: id,
                    store: store.clone(),
                    catalog: catalog.clone(),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                    auto_approval: None,
                },
                |_| async { Ok(Arc::new(CommittingChild(AtomicUsize::new(0)))) },
                crate::agent::live_session::attach::ChildFeeds::default(),
            );
            *factory_slot.lock().unwrap() = Some(owner.handle());
            (owner, events)
        }),
    );

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut child_tools = ToolRegistry::default();
    child_tools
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

    // The registry holds the root's seat until the child is committing.
    let (seats, seats_rx) = tokio::sync::watch::channel(1usize);
    let released = Arc::new(AtomicBool::new(false));
    let closed_early = Arc::new(AtomicBool::new(false));
    let handshake = {
        let (released, closed_early) = (released.clone(), closed_early.clone());
        Box::new(move || {
            if !released.load(Ordering::SeqCst) {
                closed_early.store(true, Ordering::SeqCst);
            }
            true
        })
    };
    let (_commands, input) = root_channel(root);
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            subagents: Some(children),
            close: Some(crate::agent::agent_loop::RootClose::new(
                seats_rx, handshake,
            )),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            CompletingChild,
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    }));

    let handle = loop {
        if let Some(handle) = spawner.lock().unwrap().clone() {
            break handle;
        }
        tokio::task::yield_now().await;
    };
    let receipt = handle
        .spawn(
            SpawnRequest {
                definition: "general".into(),
                assignment: "commit".into(),
                label: "committer".into(),
                spawn_tool_call_id: "spawn-call".into(),
            },
            LaunchContext {
                settings: CallSettings::default(),
                mode: crate::prompt::PromptModeRegistry::built_in()
                    .get("code")
                    .unwrap()
                    .clone(),
                instructions: InstructionSet::default(),
                tools: Arc::new(child_tools),
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
        .await
        .expect("the child's tool is committing");
    handle.stop(receipt.child_session_id).await.unwrap();
    // Let the child's Cancel reach its drain, then free the root to close.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    seats.send(0).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !run.is_finished(),
        "the root closed while its child was still committing"
    );

    released.store(true, Ordering::SeqCst);
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), run)
        .await
        .expect("the root closes once its child has finished")
        .unwrap()
        .unwrap();
    assert!(
        !closed_early.load(Ordering::SeqCst),
        "the root asked to close before its child finished"
    );
}
