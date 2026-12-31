//! A finished Subagent's Delegated Result steers the turn main is working on: it ends there at the
//! next tool boundary and the next call carries the result.
use super::*;
use miso_core::types::{InterruptCause, ResultDeliveryState, TurnStatus};
use std::time::Duration;

type Calls = mpsc::UnboundedReceiver<(PromptProjection, mpsc::UnboundedSender<ProviderEvent>)>;
type Stream = mpsc::UnboundedSender<ProviderEvent>;

const PATIENCE: Duration = Duration::from_secs(3);

/// A root loop whose provider calls, `commit` tool and `read` tool the test drives by hand.
struct Main {
    _dir: tempfile::TempDir,
    store: SessionStore,
    root: uuid::Uuid,
    commands: RootCommands,
    children: mpsc::UnboundedSender<ChildEvent>,
    calls: Calls,
    follower: Follower,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    read: Arc<HoldTool>,
    run: tokio::task::JoinHandle<Result<Session, miso_core::protocol::AgentError>>,
}

impl Main {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        Self::run(dir, store, runtime)
    }

    fn run(dir: tempfile::TempDir, store: SessionStore, runtime: LiveSession) -> Self {
        let follower = Follower::attach(runtime.feed_handle());
        let root = runtime.session().id();
        let mut children = RootSubagents::new(SubagentCoordinator::start_with(
            CoordinatorConfig {
                env: miso_core::project::ClientEnv::default(),
                models: miso_core::model_catalog::ModelCatalog::empty(),
                delegating_session_id: root,
                store: store.clone(),
                catalog: Arc::new(AgentCatalog::default()),
                limits: ToolLimits::default(),
                admission: miso_tools::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                max_concurrent: 4,
                shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(),
                auto_approval: None,
            },
            |_| async { Ok(Arc::new(UnusedProvider)) },
            miso_session::ChildFeeds::default(),
        ));
        let (child_tx, child_rx) = mpsc::unbounded_channel();
        children.replace_events(child_rx);
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(CommitTool {
                definition: miso_core::tool::ToolDefinition {
                    name: "commit".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: miso_core::tool::ToolEligibility::AllModes,
                    scope: miso_core::tool::ToolScope::AllSessions,
                },
                entered: entered.clone(),
                release: release.clone(),
            }))
            .unwrap();
        let read = Arc::new(HoldTool::new("read"));
        registry.register(read.clone()).unwrap();
        let (calls, prompts) = mpsc::unbounded_channel();
        let (commands, input) = root_channel(root);
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            wiring: LoopWiring {
                catalog: Some(Arc::new(AgentCatalog::default())),
                subagents: Some(children),
                ..LoopWiring::default()
            },
            ..LoopConfig::new(input, DeliveryProvider(calls), runtime, Arc::new(registry))
        }));
        Self {
            _dir: dir,
            store,
            root,
            commands,
            children: child_tx,
            calls: prompts,
            follower,
            entered,
            release,
            read,
            run,
        }
    }

    fn say(&self, text: &str) {
        self.commands
            .send(Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: text.into(),
            })
            .unwrap();
    }

    /// A Subagent finishes, and main takes its result in.
    async fn finish(&mut self, outcome: RunOutcome) {
        let child = terminal_child(self.root, outcome);
        let id = child.id();
        seed(&self.store, &child);
        self.children
            .send(ChildEvent::Finished {
                delegating_session_id: self.root,
                child_session_id: id,
                result: Ok(child),
            })
            .unwrap();
        child_result_taken(&mut self.follower, id).await;
    }

    async fn call(&mut self) -> (PromptProjection, Stream) {
        tokio::time::timeout(PATIENCE, self.calls.recv())
            .await
            .expect("a Provider Call")
            .unwrap()
    }

    /// Prompts main, whose first response calls the tool, which then runs.
    async fn working(&mut self) {
        self.say("start");
        let (_, stream) = self.call().await;
        use_tool(&stream, "one");
        self.running().await;
    }

    async fn running(&self) {
        tokio::time::timeout(PATIENCE, self.entered.notified())
            .await
            .expect("the tool runs");
    }

    /// Says `text`, whose file reference then loads until `read` is released.
    async fn loading(&mut self, text: &str) {
        self.say(text);
        tokio::time::timeout(PATIENCE, self.read.entered.notified())
            .await
            .expect("the file is being read");
    }

    async fn until(&mut self, pred: impl FnMut(&Session) -> bool) -> Session {
        self.follower.session_until_within(PATIENCE, pred).await
    }

    /// The loop has handled everything sent to it, and started no call over it.
    async fn no_call(&mut self) {
        let (reply, barrier) = miso_core::protocol::ReplySender::channel();
        self.commands
            .send_command(Command::Request {
                request_id: uuid::Uuid::new_v4(),
                session_id: self.root,
                reply,
                action: Action::SetModel("openai/barrier".parse().unwrap()),
            })
            .unwrap();
        tokio::time::timeout(PATIENCE, barrier)
            .await
            .expect("the loop answers")
            .unwrap();
        assert!(self.calls.try_recv().is_err(), "an unwanted Provider Call");
    }

    /// Stops the loop, so nothing writes once its store is gone.
    async fn shut_down(self) {
        self.commands.send_command(Command::Shutdown).unwrap();
        self.run.await.unwrap().unwrap();
    }

    /// Stops the loop and reopens its Session in a new one.
    async fn restart(self) -> Self {
        self.commands.send_command(Command::Shutdown).unwrap();
        self.run.await.unwrap().unwrap();
        drop(self.follower);
        let resume = StartupSessionMode::Resume(self.root);
        let runtime = LiveSession::start_mode(self.store.clone(), resume).unwrap();
        Self::run(self._dir, self.store, runtime)
    }
}

/// A response that calls the tool as `call` and ends.
fn use_tool(stream: &Stream, call: &str) {
    for event in [
        ProviderEvent::ToolCallStarted {
            item_id: format!("{call}-item"),
            call_id: format!("{call}-call"),
            name: "commit".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: format!("{call}-item"),
            arguments: "{}".into(),
        },
    ] {
        stream.send(event).unwrap();
    }
    done(stream);
}

fn done(stream: &Stream) {
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
}

fn reply(stream: &Stream, text: &str) {
    stream.send(ProviderEvent::TextDelta(text.into())).unwrap();
    done(stream);
}

fn completed(response: &str) -> RunOutcome {
    RunOutcome::Completed {
        response: response.into(),
    }
}

fn cancelled(response: &str) -> RunOutcome {
    RunOutcome::Cancelled {
        incomplete_response: response.into(),
    }
}

/// Where the first prompt turn that `pred` takes is.
fn position(prompt: &PromptProjection, pred: impl Fn(&PromptTurn) -> bool) -> usize {
    prompt
        .turns()
        .iter()
        .position(pred)
        .unwrap_or_else(|| panic!("missing from {:?}", prompt.turns()))
}

fn said(prompt: &PromptProjection, text: &str) -> usize {
    position(prompt, |turn| match turn {
        PromptTurn::User { content } | PromptTurn::Assistant { content } => content.contains(text),
        _ => false,
    })
}

fn carries(prompt: &PromptProjection, text: &str) -> bool {
    prompt
        .turns()
        .iter()
        .any(|turn| matches!(turn, PromptTurn::User { content } if content.contains(text)))
}

fn interrupt_causes(session: &Session) -> Vec<Option<InterruptCause>> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .map(|turn| turn.interrupt_cause())
        .collect()
}

fn answered(session: &Session) -> bool {
    !session.has_active_assistant_turn()
}

#[tokio::test]
async fn waiting_results_and_a_queued_message_go_with_the_call_after_the_tool_settles() {
    let mut main = Main::new();
    main.working().await;
    main.finish(completed("first answer")).await;
    main.finish(completed("second answer")).await;
    main.say("human steering");
    main.until(Session::has_ready_user_turn).await;
    // A running tool is not cut off.
    main.no_call().await;

    main.release.notify_one();
    let (prompt, stream) = main.call().await;
    let output = position(&prompt, |turn| {
        matches!(turn, PromptTurn::ToolOutput { .. })
    });
    assert!(output < said(&prompt, "first answer"));
    assert!(said(&prompt, "first answer") < said(&prompt, "second answer"));
    assert!(said(&prompt, "second answer") < said(&prompt, "human steering"));
    assert!(
        !prompt
            .turns()
            .iter()
            .any(|turn| matches!(turn, PromptTurn::Stopped { .. }))
    );

    reply(&stream, "reaction text");
    let session = main
        .until(|session| answered(session) && !session.has_submitting_child_results())
        .await;
    assert_eq!(
        interrupt_causes(&session),
        [Some(InterruptCause::Steering), None]
    );
    main.no_call().await;

    // Later prompts read: turn, result, reaction.
    main.say("next");
    let (prompt, _stream) = main.call().await;
    let output = position(&prompt, |turn| {
        matches!(turn, PromptTurn::ToolOutput { .. })
    });
    assert!(output < said(&prompt, "first answer"));
    assert!(said(&prompt, "second answer") < said(&prompt, "reaction text"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_streaming_reply_is_not_cut_off_for_a_result() {
    let mut main = Main::new();
    main.say("start");
    let (_, stream) = main.call().await;
    stream
        .send(ProviderEvent::TextDelta("thinking aloud".into()))
        .unwrap();
    main.finish(completed("child answer")).await;
    // The tool is called and finishes while the response still streams.
    stream
        .send(ProviderEvent::ToolCallStarted {
            item_id: "one-item".into(),
            call_id: "one-call".into(),
            name: "commit".into(),
        })
        .unwrap();
    stream
        .send(ProviderEvent::ToolCallArgumentsDone {
            item_id: "one-item".into(),
            arguments: "{}".into(),
        })
        .unwrap();
    main.running().await;
    main.release.notify_one();
    main.until(|session| session.has_active_assistant_turn() && !session.has_open_tool_item())
        .await;
    stream
        .send(ProviderEvent::TextDelta(" and more".into()))
        .unwrap();
    let session = main
        .until(|session| {
            session.turns().iter().any(|turn| {
                turn.as_assistant()
                    .is_some_and(|turn| turn.items().len() > 2)
            })
        })
        .await;
    assert!(session.is_in_flight());
    main.no_call().await;

    done(&stream);
    let (prompt, _stream) = main.call().await;
    assert!(said(&prompt, "and more") < said(&prompt, "child answer"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_cancelled_result_steers_a_working_main() {
    let mut main = Main::new();
    main.working().await;
    main.finish(cancelled("stopped early")).await;
    main.release.notify_one();
    let (prompt, stream) = main.call().await;
    assert!(carries(&prompt, "stopped early"));
    reply(&stream, "noted");
    main.until(|session| answered(session) && !session.has_submitting_child_results())
        .await;
    main.no_call().await;
    main.shut_down().await;
}

#[tokio::test]
async fn a_cancelled_result_never_wakes_an_idle_main() {
    let mut main = Main::new();
    main.working().await;
    main.release.notify_one();
    let (_, stream) = main.call().await;
    reply(&stream, "all done");
    main.until(answered).await;

    main.finish(cancelled("stopped early")).await;
    main.no_call().await;

    // It goes with whatever call starts next: here the one another result wakes.
    main.finish(completed("late answer")).await;
    let (prompt, _stream) = main.call().await;
    assert!(carries(&prompt, "stopped early"));
    assert!(carries(&prompt, "late answer"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_user_stop_with_a_result_waiting_starts_nothing() {
    let mut main = Main::new();
    main.say("start");
    let (_, stream) = main.call().await;
    stream
        .send(ProviderEvent::TextDelta("thinking aloud".into()))
        .unwrap();
    main.finish(completed("child answer")).await;
    let session = main.follower.session();
    main.commands.send(cancel_latest(&session)).unwrap();
    let session = main.until(answered).await;
    assert_eq!(interrupt_causes(&session), [Some(InterruptCause::UserStop)]);
    main.no_call().await;

    main.say("go on");
    let (prompt, _stream) = main.call().await;
    assert!(carries(&prompt, "child answer"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_call_that_fails_before_it_answers_keeps_the_result_without_retrying() {
    let mut main = Main::new();
    main.working().await;
    main.finish(completed("child answer")).await;
    main.release.notify_one();
    let (_, stream) = main.call().await;
    drop(stream);
    let session = main
        .until(|session| {
            session.has_pending_child_results() && !session.has_submitting_child_results()
        })
        .await;
    assert!(session.last_turn_interrupted());
    main.no_call().await;

    main.say("retry");
    let (prompt, _stream) = main.call().await;
    assert!(carries(&prompt, "child answer"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_restart_between_the_cut_and_the_reply_keeps_the_result_for_the_next_prompt() {
    let mut main = Main::new();
    main.working().await;
    main.finish(completed("child answer")).await;
    main.release.notify_one();
    let (_, _stream) = main.call().await;

    let mut main = main.restart().await;
    let session = main.follower.session();
    assert!(session.has_pending_child_results());
    assert!(session.turns().iter().any(|turn| {
        matches!(&**turn, miso_core::types::Turn::DelegatedResult(result)
            if result.attribution().delivery == ResultDeliveryState::Pending)
    }));
    assert_eq!(interrupt_causes(&session), [Some(InterruptCause::Steering)]);
    main.no_call().await;

    main.say("go on");
    let (prompt, stream) = main.call().await;
    let output = position(&prompt, |turn| {
        matches!(turn, PromptTurn::ToolOutput { .. })
    });
    assert!(output < said(&prompt, "child answer"));
    assert!(said(&prompt, "child answer") < said(&prompt, "go on"));
    reply(&stream, "read it");
    main.until(|session| {
        session
            .turns()
            .iter()
            .filter_map(|turn| turn.as_assistant())
            .next_back()
            .is_some_and(|turn| turn.status() == TurnStatus::Finalized)
    })
    .await;
    main.shut_down().await;
}

#[tokio::test]
async fn a_result_behind_a_loading_message_waits_and_one_call_takes_both() {
    let mut main = Main::new();
    main.loading("look at @slow.txt").await;
    main.finish(completed("child answer")).await;
    main.no_call().await;

    main.read.release.notify_one();
    let (prompt, _stream) = main.call().await;
    assert!(said(&prompt, "look at") < said(&prompt, "child answer"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_result_behind_a_load_that_fails_is_sent_alone_and_leaves_nothing_to_continue() {
    let mut main = Main::new();
    // The traversal fails the load once the other file has been read.
    main.loading("look at @slow.txt and @../outside").await;
    main.finish(completed("child answer")).await;
    main.read.release.notify_one();
    let (prompt, stream) = main.call().await;
    assert!(carries(&prompt, "child answer"));
    assert!(!carries(&prompt, "look at"));
    reply(&stream, "noted");
    main.until(|session| answered(session) && !session.has_submitting_child_results())
        .await;

    let mut main = main.restart().await;
    assert!(!main.follower.session().would_continue([]));
    main.no_call().await;
    main.shut_down().await;
}

#[tokio::test]
async fn a_result_that_ends_a_turn_while_a_message_loads_waits_for_it() {
    let mut main = Main::new();
    main.working().await;
    main.loading("look at @slow.txt").await;
    main.finish(completed("child answer")).await;
    main.release.notify_one();
    main.until(answered).await;
    main.no_call().await;

    main.read.release.notify_one();
    let (prompt, _stream) = main.call().await;
    assert!(said(&prompt, "look at") < said(&prompt, "child answer"));
    main.shut_down().await;
}

#[tokio::test]
async fn a_cancel_during_a_load_leaves_the_result_behind_it_waiting() {
    let mut main = Main::new();
    main.loading("look at @slow.txt").await;
    main.finish(completed("child answer")).await;
    let session = main.follower.session();
    main.commands.send(cancel_latest(&session)).unwrap();
    // The stop waits for the read to end.
    main.read.release.notify_one();
    let session = main
        .until(|session| !session.pending_restorations().is_empty())
        .await;
    assert!(session.has_pending_child_results());
    main.no_call().await;

    main.say("go on");
    let (prompt, _stream) = main.call().await;
    assert!(carries(&prompt, "child answer"));
    main.shut_down().await;
}
