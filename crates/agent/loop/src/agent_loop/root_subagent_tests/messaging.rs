//! The `subagent` tool's `message` action through main's own loop: a message held for a Subagent
//! whose result main has not yet imported settles while main's turn is still running the call.

use super::super::harness::{ChannelProvider, CountingProvider};
use super::*;
use miso_core::provider::types::ProviderEvent;
use miso_core::types::{Item, ToolItem, ToolItemStatus, Turn, TurnId, TurnStatus};
use std::time::Duration;
use tokio::sync::Notify;

const WAIT: Duration = Duration::from_secs(5);

/// The root's call of the `subagent` tool with `arguments`, as a model streams it.
fn subagent_call(name: &str, arguments: serde_json::Value) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::ToolCallStarted {
            item_id: format!("{name}-item"),
            call_id: format!("{name}-call"),
            name: "subagent".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: format!("{name}-item"),
            arguments: arguments.to_string(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

/// The root's `subagent` calls whose input names `action`, with the turn that holds each.
fn calls(session: &Session, action: &str) -> Vec<(TurnId, TurnStatus, ToolItem)> {
    let mut found = Vec::new();
    for turn in session.turns() {
        let Turn::Assistant(assistant) = &**turn else {
            continue;
        };
        for item in assistant.items() {
            if let Item::Tool(tool) = &**item
                && tool.name() == "subagent"
                && tool.input().contains(&format!("\"action\":\"{action}\""))
            {
                found.push((turn.id(), assistant.status(), tool.clone()));
            }
        }
    }
    found
}

/// A root loop and its Subagent. Each `Finished` event is held back until `release`, so
/// it is still ending, and main has not imported its result, when a message arrives. `ended` says
/// it is ending.
struct Rig {
    _dir: tempfile::TempDir,
    follower: Follower,
    commands: RootCommands,
    streams: mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
    child_calls: Arc<AtomicUsize>,
    ended: Arc<Notify>,
    release: Arc<Notify>,
    run: tokio::task::JoinHandle<Result<Session, AgentError>>,
    child: uuid::Uuid,
}

impl Rig {
    async fn stream(&mut self) -> mpsc::UnboundedSender<ProviderEvent> {
        tokio::time::timeout(WAIT, self.streams.recv())
            .await
            .expect("the root asks the model")
            .unwrap()
    }

    /// Main's turn started a Subagent, which answered and is ending; the model's next call
    /// messages it, and the call is running, held, when this returns.
    async fn with_a_held_message() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let mut follower = Follower::attach(runtime.feed_handle());
        let root = follower.session().id();
        let catalog = Arc::new(AgentCatalog::default());
        let child_calls = Arc::new(AtomicUsize::new(0));
        let (ended, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let children = {
            let (store, catalog, child_calls) =
                (store.clone(), catalog.clone(), child_calls.clone());
            let feeds = runtime.feed_handle().children();
            let (ended, release) = (ended.clone(), release.clone());
            RootSubagents::new({
                let child_calls = child_calls.clone();
                let (owner, mut events) = SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        env: miso_core::project::ClientEnv::default(),
                        models: miso_core::model_catalog::ModelCatalog::empty(),
                        delegating_session_id: root,
                        store: store.clone(),
                        catalog: catalog.clone(),
                        limits: ToolLimits::default(),
                        admission: miso_tools::SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
                        max_concurrent: 4,
                        shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(
                        ),
                        auto_approval: None,
                    },
                    move |_| {
                        let child_calls = child_calls.clone();
                        async move { Ok(Arc::new(CountingProvider(child_calls))) }
                    },
                    feeds.clone(),
                );
                let (relay, relayed) = mpsc::unbounded_channel();
                let (ended, release) = (ended.clone(), release.clone());
                tokio::spawn(async move {
                    while let Some(event) = events.recv().await {
                        if matches!(event, ChildEvent::Finished { .. }) {
                            ended.notify_one();
                            release.notified().await;
                        }
                        let _ = relay.send(event);
                    }
                });
                (owner, relayed)
            })
        };
        let mut registry = ToolRegistry::default();
        registry
            .register_all(delegation_tools(&catalog, children.binding()))
            .unwrap();
        let (streams_tx, streams) = mpsc::unbounded_channel();
        let (commands, input) = root_channel(root);
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            wiring: LoopWiring {
                catalog: Some(catalog),
                subagents: Some(children),
                ..LoopWiring::default()
            },
            settings: CallSettings::on_openai(),
            ..LoopConfig::new(
                input,
                ChannelProvider(streams_tx),
                runtime,
                Arc::new(registry),
            )
        }));
        let mut rig = Self {
            _dir: dir,
            follower,
            commands,
            streams,
            child_calls,
            ended,
            release,
            run,
            child: uuid::Uuid::nil(),
        };
        rig.commands
            .send(Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "delegate".into(),
            })
            .unwrap();

        // Turn one starts a Subagent, which answers and ends, its result not yet handed to main.
        let first = rig.stream().await;
        for event in subagent_call(
            "start",
            serde_json::json!({"action":"start","description":"inspection","prompt":"inspect"}),
        ) {
            first.send(event).unwrap();
        }
        rig.child = rig.follower.child_started(1).await;
        tokio::time::timeout(WAIT, rig.ended.notified())
            .await
            .expect("the Subagent ends");

        // The model's next call messages it. The message is held: the Subagent is still ending.
        let second = rig.stream().await;
        for event in subagent_call(
            "message",
            serde_json::json!({"action":"message","agent_id":rig.child,"prompt":"and then?"}),
        ) {
            second.send(event).unwrap();
        }
        rig.follower
            .session_until_within(WAIT, |session| {
                calls(session, "message")
                    .iter()
                    .any(|(_, _, tool)| tool.status() == ToolItemStatus::Running)
            })
            .await;
        rig
    }

    async fn message_call_until(
        &mut self,
        status: ToolItemStatus,
    ) -> (TurnId, TurnStatus, ToolItem) {
        let session = self
            .follower
            .session_until_within(WAIT, |session| {
                calls(session, "message")
                    .iter()
                    .any(|(_, _, tool)| tool.status() == status)
            })
            .await;
        calls(&session, "message").remove(0)
    }

    async fn shut_down(self) {
        self.commands.send_command(Command::Shutdown).unwrap();
        tokio::time::timeout(WAIT, self.run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn a_held_message_settles_while_mains_turn_is_still_running_the_call() {
    let mut rig = Rig::with_a_held_message().await;
    let (turn, status, call) = rig.message_call_until(ToolItemStatus::Running).await;
    assert_eq!(status, TurnStatus::AwaitingToolResponse);
    assert_eq!(call.model_output(), None, "the call is waiting");
    assert_eq!(
        rig.child_calls.load(Ordering::SeqCst),
        1,
        "no second Assignment yet"
    );

    // Main now takes the Subagent's result in and confirms it, with the call still running. That
    // opens the next Assignment, and the loop hands the call its settlement.
    rig.release.notify_one();
    let (same, status, call) = rig.message_call_until(ToolItemStatus::Completed).await;

    assert_eq!(same, turn, "the same turn");
    // The result main took in ends the turn here, with the call's result: the next call carries it.
    assert_eq!(status, TurnStatus::Interrupted);
    let output: serde_json::Value = serde_json::from_str(&call.model_output().unwrap()).unwrap();
    assert_eq!(
        output,
        serde_json::json!({"agent_id":rig.child, "status":"started"})
    );
    assert!(
        rig.child_calls.load(Ordering::SeqCst) >= 2,
        "the message opened a second Assignment"
    );
    rig.shut_down().await;
}

#[tokio::test]
async fn cancelling_main_ends_the_wait_of_a_held_message() {
    let mut rig = Rig::with_a_held_message().await;

    // What Ctrl-C does: main's Cancel names the latest turn.
    rig.commands
        .send(cancel_latest(&rig.follower.session()))
        .unwrap();

    let (_, _, call) = rig.message_call_until(ToolItemStatus::Interrupted).await;
    assert_eq!(call.status(), ToolItemStatus::Interrupted);
    assert_eq!(
        rig.child_calls.load(Ordering::SeqCst),
        1,
        "the message never opened an Assignment"
    );
    rig.shut_down().await;
}

/// The Assignment each Delegated Result in main's log ends.
fn numbers(session: &Session) -> Vec<u32> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().assignment_number),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_later_assignments_result_wakes_main_and_adds_only_its_own_usage() {
    let mut rig = Rig::with_a_held_message().await;
    rig.release.notify_one();
    tokio::time::timeout(WAIT, rig.ended.notified())
        .await
        .expect("the second Assignment ends");
    // The first result ended the turn that sent the message, so one call answers both.
    let stream = rig.stream().await;
    stream
        .send(ProviderEvent::TextDelta("read the first result".into()))
        .unwrap();
    stream
        .send(ProviderEvent::Usage(
            miso_core::provider::types::ProviderUsage {
                tokens: miso_core::provider::types::TokenCounts {
                    input: 42,
                    ..Default::default()
                },
                billed: None,
            },
        ))
        .unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    rig.follower
        .session_until_within(WAIT, |session| {
            session.turns().iter().any(|turn| {
                turn.as_assistant()
                    .is_some_and(|turn| turn.status() == TurnStatus::Finalized)
            })
        })
        .await;
    assert!(rig.streams.try_recv().is_err(), "main is idle");
    let before = rig.follower.session();
    assert_eq!(before.usage().tokens.input, 42 + CountingProvider::INPUT);
    assert_eq!(before.live().context_breakdown().unwrap().fill.used, 42);

    rig.release.notify_one();

    let _woken = rig.stream().await;
    let session = rig
        .follower
        .session_until_within(WAIT, |session| numbers(session) == [0, 1])
        .await;
    assert_eq!(
        session.usage().tokens.input,
        42 + 2 * CountingProvider::INPUT,
        "one call's usage from each Assignment"
    );
    assert!(
        rig.follower.child_feeds().sessions().is_empty(),
        "no Subagent is running to be counted again"
    );
    assert_eq!(
        session.live().context_breakdown(),
        before.live().context_breakdown()
    );
    rig.shut_down().await;
}

#[tokio::test]
async fn a_root_with_no_client_stays_up_while_a_message_to_a_subagent_is_still_sending() {
    use miso_core::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, MessageContent,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let mut runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let root = runtime.session().id();
    let child = Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            root,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    );
    runtime.change(|draft| {
        draft.apply_certain_decider(|s| {
            s.record_delegated_message(
                uuid::Uuid::new_v4(),
                &child,
                MessageContent::Text("hello".into()),
            )
        });
    });
    let (_seats, seats_rx) = tokio::sync::watch::channel(0usize);
    let (commands, input) = root_channel(root);
    let (calls, _streams) = mpsc::unbounded_channel();
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            close: Some(crate::agent_loop::RootClose::new(
                seats_rx,
                Box::new(|| true),
            )),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            ChannelProvider(calls),
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    }));

    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(!run.is_finished(), "the message is not yet delivered");
    commands.send_command(Command::Shutdown).unwrap();
    tokio::time::timeout(WAIT, run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
