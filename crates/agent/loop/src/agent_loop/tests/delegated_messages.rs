//! A user's text addressed to a Subagent, through main's real loop and a real coordinator: what
//! the Subagent receives, what main's transcript records, what the Client is answered, and that
//! main keeps serving meanwhile. `drains` covers a message in flight when main stops or switches.

use super::harness::follower::Follower;
use super::harness::{ChannelProvider, RootCommands, cancel_latest, root_channel};
use super::*;
use crate::fake_providers::FakeProviders;
use crate::subagents::delivery::{Delivery, answered};
use crate::subagents::{
    ChildEvent, CoordinatorConfig, LaunchContext, SpawnRequest, SubagentCoordinator, SubagentHandle,
};
use miso_core::config::{DirectoryTrust, SandboxMode};
use miso_core::definitions::AgentCatalog;
use miso_core::project::ClientEnv;
use miso_core::project::Project;
use miso_core::protocol::{Message, Reply, ReplySender};
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::shell_permissions::ShellPermissions;
use miso_core::types::{DelegatedMessageStatus, DelegatedMessageTurn, MessageContent, TurnId};
use miso_session::ChildFeeds;
use miso_session::SessionStore;
use miso_session::StartupSessionMode;
use miso_session::read_log;
use miso_tools::SandboxPolicy;
use miso_tools::SharedAdmission;
use miso_tools::ShellSandbox;
use miso_tools::{Availability, Backend};
use miso_tools::{ShellGate, runtime_tools};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

mod commands;
mod crashes;
mod drains;
mod loads;
mod refusals;
mod retries;
mod stops;

pub(super) const WAIT: Duration = Duration::from_secs(5);
/// Long enough for the loop to take what it was sent and for a task to run as far as it can.
pub(super) const SETTLE: Duration = Duration::from_millis(250);

/// Delivers `message` to Subagent `id` and answers at once: the coordinator's `deliver` seam is
/// test-only, so the tests build it on production `begin_delivery` here.
pub(super) async fn deliver(handle: &SubagentHandle, id: Uuid, message: Message) -> Delivery {
    answered(handle.begin_delivery(id, message)).await
}

/// A Subagent's model: answers `done` once `open` says so, and counts its calls. Before that its
/// stream says nothing, so the Subagent is running.
pub(super) struct Child {
    calls: Arc<AtomicUsize>,
    /// The user text of each prompt it was sent, one list per call.
    prompts: Arc<Mutex<Vec<Vec<String>>>>,
    /// What each call was sent besides the user text.
    seen: Arc<Mutex<Vec<Seen>>>,
    open: watch::Receiver<bool>,
}

/// What one call of a Subagent's model was sent: its turns as `user: text`, `call: shell` and
/// `output: text` lines, the tools it was offered and its system context.
pub(super) struct Seen {
    pub(super) outline: Vec<String>,
    pub(super) tools: Vec<String>,
    pub(super) system: String,
}

fn outline(turns: &[miso_core::projection::PromptTurn]) -> Vec<String> {
    use miso_core::projection::PromptTurn;
    turns
        .iter()
        .map(|turn| match turn {
            PromptTurn::User { content } => format!("user: {content}"),
            PromptTurn::Assistant { content } => format!("assistant: {content}"),
            PromptTurn::ToolCall { name, .. } => format!("call: {name}"),
            PromptTurn::ToolOutput { output, .. } => {
                // A shell result reads `exit code: N`, then `stdout:` and what the command
                // printed; show just that.
                let printed = output
                    .split_once("stdout:\n")
                    .map_or(output.as_str(), |(_, printed)| printed);
                format!("output: {}", printed.trim())
            }
            PromptTurn::Reasoning { .. } => "reasoning".to_string(),
            PromptTurn::Stopped { .. } => "stopped".to_string(),
        })
        .collect()
}

impl Provider for Child {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &miso_core::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(Seen {
            outline: outline(prompt.turns()),
            tools: prompt.tool_names(),
            system: format!("{:?}", prompt.system_context()),
        });
        self.prompts.lock().unwrap().push(
            prompt
                .turns()
                .iter()
                .filter_map(|turn| match turn {
                    miso_core::projection::PromptTurn::User { content } => Some(content.clone()),
                    _ => None,
                })
                .collect(),
        );
        let mut open = self.open.clone();
        Box::pin(futures::StreamExt::flatten(futures::stream::once(
            async move {
                let _ = open.wait_for(|open| *open).await;
                futures::stream::iter([
                    ProviderEvent::TextDelta("done".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ])
            },
        )))
    }
}

/// What a test varies about the root it runs.
#[derive(Clone)]
pub(super) struct Setup {
    /// Whether a Subagent answers at once; otherwise it runs until `Rig::open`.
    pub(super) child_answers: bool,
    /// Whether the log writer holds everything until `Rig::resume_writer`.
    pub(super) paused: bool,
    /// Whether each `Finished` event waits for `Rig::release`.
    pub(super) hold_finished: bool,
    /// Whether the coordinator's `MessageSettled` events are lost on their way to main's loop.
    pub(super) lose_settlements: bool,
    /// Whether a cross-provider switch is possible, resolving on `Rig::resolve_switch`.
    pub(super) switch: bool,
    pub(super) limit: usize,
    /// The Agent Definition files in `config/agents`, by name.
    pub(super) agents: Vec<&'static str>,
    /// Skills the root knows, by name.
    pub(super) skills: Vec<&'static str>,
    /// Whether the root has the workspace tools (the shell among them), as a real root does, so
    /// the Subagents a restart makes can run the user's commands.
    pub(super) workspace_tools: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            child_answers: false,
            paused: false,
            hold_finished: false,
            lose_settlements: false,
            switch: false,
            limit: 4,
            agents: Vec::new(),
            skills: Vec::new(),
            workspace_tools: false,
        }
    }
}

pub(super) struct Rig {
    pub(super) dir: tempfile::TempDir,
    pub(super) store: SessionStore,
    pub(super) root: Uuid,
    pub(super) follower: Follower,
    commands: RootCommands,
    pub(super) streams: mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
    run: JoinHandle<Result<Session, AgentError>>,
    handle: Arc<Mutex<Option<SubagentHandle>>>,
    pub(super) child_calls: Arc<AtomicUsize>,
    pub(super) child_prompts: Arc<Mutex<Vec<Vec<String>>>>,
    pub(super) child_seen: Arc<Mutex<Vec<Seen>>>,
    open: watch::Sender<bool>,
    pub(super) ended: Arc<Notify>,
    release: Arc<Notify>,
    switch: Arc<Notify>,
    pause: Option<miso_session::WriterPause>,
    pub(super) faults: miso_session::WriterFaults,
    spawned: usize,
}

/// A root that ended, its Session on disk.
pub(super) struct Stopped {
    dir: tempfile::TempDir,
    pub(super) store: SessionStore,
    pub(super) root: Uuid,
}

impl Stopped {
    pub(super) fn dir_path(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// The lines of Subagent `child`'s log that carry Request ID `id`: it took the message when
    /// there are some.
    pub(super) fn child_lines(&self, child: Uuid, id: Uuid) -> usize {
        read_log(&self.store.child_log_path(self.root, child))
            .map(|lines| lines.iter().filter(|l| l.request_id == Some(id)).count())
            .unwrap_or(0)
    }

    /// The root's Session as its log holds it.
    pub(super) fn root_session(&self) -> Session {
        self.store.read(self.root).unwrap().session
    }

    /// The Subagent's Session as its log holds it.
    pub(super) fn child(&self, child: Uuid) -> Session {
        self.store.read_child(self.root, child).unwrap().session
    }

    /// Starts the Session again.
    pub(super) fn resume(self, setup: Setup) -> Rig {
        let runtime =
            LiveSession::start_mode(self.store.clone(), StartupSessionMode::Resume(self.root))
                .unwrap();
        Rig::boot(self.dir, self.store, runtime, setup)
    }
}

/// A launch context whose tools are the real workspace tools, run by `/bin/sh` in `workspace`,
/// for a Subagent that runs in Mode `mode`.
pub(super) fn shell_context(workspace: &std::path::Path, mode: &str) -> LaunchContext {
    LaunchContext {
        mode: PromptModeRegistry::built_in().get(mode).unwrap().clone(),
        tools: miso_tools::workspace_tools(
            workspace.to_path_buf(),
            std::path::PathBuf::from("/bin/sh"),
            &ToolLimits::default(),
            Arc::default(),
        )
        .unwrap(),
        ..context()
    }
}

/// The workspace tools under a Sandbox whose "bwrap" is `echo`: a sandboxed call prints its argv
/// and runs nothing, so a command that leaves a file behind ran outside the Sandbox. Works with no
/// real backend. Every shell call is gated by a prompt in `prompt` mode.
pub(super) fn echo_sandbox_tools(
    mode: SandboxMode,
    trust: DirectoryTrust,
    root: &std::path::Path,
    env: ClientEnv,
) -> Arc<ToolRegistry> {
    let sandbox = ShellSandbox::new(
        mode,
        Availability::Available(Backend::Bubblewrap("/bin/echo".into())),
        || {
            SandboxPolicy::new(
                root,
                &env,
                &root.join("auth.json"),
                &root.join("run"),
                trust,
            )
        },
    )
    .unwrap();
    let tools = runtime_tools(
        root.to_path_buf(),
        "/bin/sh".into(),
        env,
        &ToolLimits::default(),
        Arc::default(),
        &[],
        ShellGate {
            permissions: ShellPermissions::prompt_always(),
            sandbox: Arc::new(sandbox),
        },
    );
    Arc::new(tools.unwrap())
}

pub(super) fn context() -> LaunchContext {
    LaunchContext {
        settings: CallSettings::on_openai(),
        mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
        instructions: InstructionSet::default(),
        tools: Arc::new(ToolRegistry::default()),
    }
}

impl Rig {
    /// A new root with no Subagents.
    pub(super) fn start(setup: Setup) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        // The first durable commit opens the log, which the writer faults need.
        // Answered, so that reopening the root does not take it for cut off and send it again.
        runtime.change(|draft| {
            miso_session::add_turn(draft, "seed");
            let started = draft.session().start_assistant_turn().unwrap();
            draft.stream(&started).unwrap();
            draft
                .apply_decider(|s| s.finalize_assistant_turn())
                .unwrap();
        });
        runtime.flush_blocking_for_test().unwrap();
        Self::boot(dir, store, runtime, setup)
    }

    /// Ends this root and starts the same Session again, as a restart of Miso does: its
    /// Subagents are idle and no coordinator knows them.
    pub(super) async fn reopen(self, setup: Setup) -> Self {
        self.stop().await.resume(setup)
    }

    /// Ends this root, leaving its Session on disk.
    pub(super) async fn stop(self) -> Stopped {
        self.stop_after(Duration::ZERO).await
    }

    /// Asks the loop to shut down, lets it run for `wait` with the log writer as it is, then
    /// lets the writer go and waits for the end.
    pub(super) async fn stop_after(self, wait: Duration) -> Stopped {
        let Self {
            dir,
            store,
            root,
            commands,
            run,
            pause,
            ..
        } = self;
        commands.send_command(Command::Shutdown).unwrap();
        tokio::time::sleep(wait).await;
        drop(pause);
        tokio::time::timeout(WAIT, run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        Stopped { dir, store, root }
    }

    fn boot(
        dir: tempfile::TempDir,
        store: SessionStore,
        runtime: LiveSession,
        setup: Setup,
    ) -> Self {
        let root = runtime.session().id();
        let pause = setup
            .paused
            .then(|| runtime.log_for_test().pause_writer_for_test());
        let faults = runtime.writer_faults_for_test();
        let follower = Follower::attach(runtime.feed_handle());
        let agents = dir.path().join("config/agents");
        std::fs::create_dir_all(&agents).unwrap();
        for name in &setup.agents {
            std::fs::write(
                agents.join(format!("{name}.md")),
                "---\ndescription: a test agent\n---\nWork.\n",
            )
            .unwrap();
        }
        let catalog = Arc::new(AgentCatalog::load(
            &dir.path().join("config/miso.toml"),
            dir.path(),
            &miso_core::config::ProviderTable::built_in(),
        ));
        let child_calls = Arc::new(AtomicUsize::new(0));
        let child_prompts = Arc::new(Mutex::new(Vec::new()));
        let child_seen = Arc::new(Mutex::new(Vec::new()));
        let (open, gate) = watch::channel(setup.child_answers);
        let child = Arc::new(Child {
            calls: child_calls.clone(),
            prompts: child_prompts.clone(),
            seen: child_seen.clone(),
            open: gate,
        });
        let (ended, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let handle = Arc::new(Mutex::new(None));
        let feeds: ChildFeeds = runtime.feed_handle().children();
        let factory = {
            let (store, catalog, handle) = (store.clone(), catalog.clone(), handle.clone());
            let (ended, release) = (ended.clone(), release.clone());
            let (limit, hold, lose) = (setup.limit, setup.hold_finished, setup.lose_settlements);
            move |id: uuid::Uuid| {
                let child = child.clone();
                let (owner, mut events) = SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        env: miso_core::project::ClientEnv::default(),
                        models: miso_core::model_catalog::ModelCatalog::empty(),
                        delegating_session_id: id,
                        store: store.clone(),
                        catalog: catalog.clone(),
                        limits: ToolLimits::default(),
                        admission: SharedAdmission::new(NonZeroUsize::new(8).unwrap()),
                        max_concurrent: limit,
                        shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(
                        ),
                        auto_approval: None,
                    },
                    move |_| {
                        let child = child.clone();
                        async move { Ok(child) }
                    },
                    feeds.clone(),
                );
                *handle.lock().unwrap() = Some(owner.handle());
                if !hold && !lose {
                    return (owner, events);
                }
                // Each `Finished` event waits, so the Subagent is still ending and main has not
                // imported its result.
                let (relay, relayed) = mpsc::unbounded_channel();
                let (ended, release) = (ended.clone(), release.clone());
                tokio::spawn(async move {
                    while let Some(event) = events.recv().await {
                        if lose && matches!(event, ChildEvent::MessageSettled { .. }) {
                            continue;
                        }
                        if hold && matches!(event, ChildEvent::Finished { .. }) {
                            ended.notify_one();
                            release.notified().await;
                        }
                        let _ = relay.send(event);
                    }
                });
                (owner, relayed)
            }
        };
        let children = RootSubagents::new(factory(root));
        let mut registry = if setup.workspace_tools {
            miso_tools::runtime_tools(
                dir.path().to_path_buf(),
                std::path::PathBuf::from("/bin/sh"),
                miso_core::project::ClientEnv::capture(),
                &ToolLimits::default(),
                Arc::default(),
                &[],
                miso_tools::ShellGate {
                    permissions: miso_core::shell_permissions::ShellPermissions::prompt_always(),
                    sandbox: Arc::new(miso_tools::ShellSandbox::Off),
                },
            )
            .unwrap()
        } else {
            ToolRegistry::default()
        };
        registry
            .register_all(delegation_tools(&catalog, children.binding()))
            .unwrap();
        let (streams_tx, streams) = mpsc::unbounded_channel();
        let switch = Arc::new(Notify::new());
        let provider_switch = setup.switch.then(|| {
            let (tx, release) = (streams_tx.clone(), switch.clone());
            FakeProviders::switch(
                move |_| {
                    let (tx, release) = (tx.clone(), release.clone());
                    Box::pin(async move {
                        release.notified().await;
                        Ok(ChannelProvider(tx))
                    })
                },
                Vec::new,
            )
        });
        let skills = (!setup.skills.is_empty()).then(|| skills_named(&setup.skills, dir.path()));
        let (commands, input) = root_channel(root);
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            settings: CallSettings::on_openai(),
            skills: skills.unwrap_or_default(),
            wiring: LoopWiring {
                catalog: Some(catalog),
                subagents: Some(children),
                provider_switch,
                ..LoopWiring::default()
            },
            ..LoopConfig::new(
                input,
                ChannelProvider(streams_tx),
                runtime,
                Arc::new(registry),
            )
        }));
        Self {
            dir,
            store,
            root,
            follower,
            commands,
            streams,
            run,
            handle,
            child_calls,
            child_prompts,
            child_seen,
            open,
            ended,
            release,
            switch,
            pause,
            faults,
            spawned: 0,
        }
    }

    pub(super) fn handle(&self) -> SubagentHandle {
        self.handle
            .lock()
            .unwrap()
            .clone()
            .expect("the coordinator exists")
    }

    /// Starts a Subagent and waits until the root lists it.
    pub(super) async fn spawn(&mut self, definition: &str) -> Uuid {
        self.spawn_with(definition, context()).await
    }

    pub(super) async fn spawn_with(&mut self, definition: &str, context: LaunchContext) -> Uuid {
        let request = SpawnRequest {
            definition: definition.into(),
            assignment: "inspect".into(),
            label: "inspection".into(),
            spawn_tool_call_id: Uuid::new_v4().to_string(),
        };
        let id = self
            .handle()
            .spawn(request, context)
            .await
            .unwrap()
            .child_session_id;
        self.spawned += 1;
        self.follower.child_started(self.spawned).await;
        id
    }

    /// Lets the Subagents' model answer.
    pub(super) fn open(&self) {
        self.open.send_replace(true);
    }

    /// Makes the Subagents' model say nothing again.
    pub(super) fn close(&self) {
        self.open.send_replace(false);
    }

    /// Delivers `command` to Subagent `child` as the user's `!cmd`, under Request ID `id`.
    pub(super) async fn command(&self, child: Uuid, id: Uuid, command: &str) -> Delivery {
        let message = miso_core::protocol::Message {
            id,
            text: command.into(),
            from: miso_core::protocol::Sender::UserShellCall,
        };
        deliver(&self.handle(), child, message).await
    }

    pub(super) fn release(&self) {
        self.release.notify_one();
    }

    pub(super) fn resolve_switch(&self) {
        self.switch.notify_one();
    }

    pub(super) fn resume_writer(&mut self) {
        self.pause = None;
    }

    /// Sends `text` to Subagent `child` under a new Request ID.
    pub(super) fn text(&self, child: Uuid, text: &str) -> (Uuid, oneshot::Receiver<Reply>) {
        let id = Uuid::new_v4();
        (id, self.text_as(id, child, text))
    }

    /// Sends `text` to Subagent `child` under Request ID `id`, as a retry does.
    pub(super) fn text_as(&self, id: Uuid, child: Uuid, text: &str) -> oneshot::Receiver<Reply> {
        let (reply, receiver) = ReplySender::channel();
        self.commands
            .send_command(Command::Request {
                request_id: id,
                session_id: child,
                reply,
                action: Action::SubmitComposer {
                    submission_id: Uuid::new_v4(),
                    text: text.into(),
                },
            })
            .unwrap();
        receiver
    }

    /// Sends `action` to Session `to` and returns its Request ID and reply.
    pub(super) fn request(&self, to: Uuid, action: Action) -> (Uuid, oneshot::Receiver<Reply>) {
        let id = Uuid::new_v4();
        (id, self.request_as(id, to, action))
    }

    pub(super) fn request_as(
        &self,
        id: Uuid,
        to: Uuid,
        action: Action,
    ) -> oneshot::Receiver<Reply> {
        let (reply, receiver) = ReplySender::channel();
        self.commands
            .send_command(Command::Request {
                request_id: id,
                session_id: to,
                reply,
                action,
            })
            .unwrap();
        receiver
    }

    /// Main's Ctrl-C.
    pub(super) fn ctrl_c(&mut self) -> oneshot::Receiver<Reply> {
        let action = cancel_latest(&self.follower.session());
        self.request(self.root, action).1
    }

    /// The Delegated Messages main's transcript holds, in order.
    pub(super) fn recorded(&mut self) -> Vec<DelegatedMessageTurn> {
        self.follower
            .session()
            .turns()
            .iter()
            .filter_map(|turn| match &**turn {
                Turn::DelegatedMessage(message) => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    /// The model calls main made.
    pub(super) fn main_calls(&mut self) -> usize {
        let mut calls = 0;
        while self.streams.try_recv().is_ok() {
            calls += 1;
        }
        calls
    }

    /// Lets every Subagent answer and ends the root.
    pub(super) async fn finish(self) -> Stopped {
        self.open.send_replace(true);
        self.stop().await
    }
}

fn skills_named(names: &[&str], dir: &std::path::Path) -> Arc<miso_core::skills::SkillCatalog> {
    for name in names {
        let path = dir.join(".agents/skills").join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Do work\n---\nFull instructions"),
        )
        .unwrap();
    }
    Arc::new(miso_core::skills::SkillCatalog::discover(
        None,
        dir,
        None,
        &ToolLimits::default(),
    ))
}

/// The reply, waited for.
pub(super) async fn reply(receiver: oneshot::Receiver<Reply>) -> Reply {
    tokio::time::timeout(WAIT, receiver)
        .await
        .expect("the Client is answered")
        .expect("the reply is sent")
}

/// What a message is refused with when main stopped before it could be sent.
pub(super) fn main_stopped() -> Rejection {
    Rejection::DeliveryFailed("main was stopped before it was sent".into())
}

/// Whether `reply` accepted a user's text, whichever lines it wrote.
pub(super) fn is_accepted(reply: &Reply) -> bool {
    matches!(
        reply,
        Reply::Accepted {
            outcome: Some(Outcome::UserTurn),
            ..
        }
    )
}

pub(super) fn rejected(reply: &Reply) -> Option<Rejection> {
    match reply {
        Reply::Rejected { reason } => Some(reason.clone()),
        _ => None,
    }
}

/// The text each User Turn of `session` holds, one string per item.
pub(super) fn user_texts(session: &Session) -> Vec<String> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .flat_map(|turn| turn.items().iter().map(|item| item.text().to_owned()))
        .collect()
}

/// The `Stop`/text turn ids are the Request IDs of what was sent.
pub(super) fn recorded_ids(messages: &[DelegatedMessageTurn]) -> Vec<TurnId> {
    messages.iter().map(DelegatedMessageTurn::id).collect()
}

#[tokio::test]
async fn the_subagent_gets_the_exact_text_and_main_makes_no_model_call() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let exact = "  fix the *parser*, not the lexer\n  twice  ";

    let (id, answer) = rig.text(child, exact);
    let answer = reply(answer).await;

    assert!(is_accepted(&answer), "{answer:?}");
    let seen = rig
        .follower
        .child_until(child, |s| user_texts(s).iter().any(|text| text == exact))
        .await;
    assert!(user_texts(&seen).contains(&exact.to_owned()));
    assert_eq!(rig.main_calls(), 0, "main's model was never asked");
    let recorded = rig.recorded();
    assert_eq!(recorded_ids(&recorded), [id]);
    assert_eq!(recorded[0].content(), &MessageContent::Text(exact.into()));
    assert_eq!(recorded[0].delivery(), &DelegatedMessageStatus::Delivered);
    rig.finish().await;
}

#[tokio::test]
async fn a_message_leaves_mains_stream_running_and_a_result_wakes_an_idle_main() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let (_, submitted) = rig.request(
        rig.root,
        Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "work".into(),
        },
    );
    reply(submitted).await;
    let stream = tokio::time::timeout(WAIT, rig.streams.recv())
        .await
        .expect("main asks the model")
        .unwrap();
    stream
        .send(ProviderEvent::TextDelta("thinking".into()))
        .unwrap();

    let (_, answer) = rig.text(child, "and the tests?");
    assert!(is_accepted(&reply(answer).await));

    // Main's stream was not cancelled, and goes on to the end.
    stream.send(ProviderEvent::TextDelta(" on".into())).unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    let session = rig
        .follower
        .session_until(|s| {
            s.turns().iter().any(|turn| {
                turn.as_assistant().is_some_and(|t| {
                    t.status() == miso_core::types::TurnStatus::Finalized
                        && t.response_text() == "thinking on"
                })
            })
        })
        .await;
    assert!(session.turns().iter().all(|turn| {
        turn.as_assistant()
            .is_none_or(|t| t.status() == miso_core::types::TurnStatus::Finalized)
    }));
    assert_eq!(rig.main_calls(), 0, "the message started no second call");

    // Main is idle: the Subagent's result, not the message, starts a call.
    rig.open();
    tokio::time::timeout(WAIT, rig.streams.recv())
        .await
        .expect("the result wakes main")
        .unwrap();
    rig.finish().await;
}

#[tokio::test]
async fn main_keeps_serving_while_a_message_is_held() {
    let mut rig = Rig::start(Setup {
        child_answers: true,
        hold_finished: true,
        ..Setup::default()
    });
    let child = rig.spawn("general").await;
    tokio::time::timeout(WAIT, rig.ended.notified())
        .await
        .expect("the Subagent is ending");

    // Its result is not in main's log yet, so the message is held.
    let (_, held) = rig.text(child, "and then?");
    let (_, other) = rig.request(rig.root, Action::SetMode("plan".into()));

    let served = reply(other).await;
    assert!(matches!(served, Reply::Accepted { .. }), "{served:?}");
    let recorded = rig.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].delivery(), &DelegatedMessageStatus::Sending);
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 1);

    // Main confirms the result; the message opens the next Assignment and settles.
    rig.release();
    assert!(is_accepted(&reply(held).await));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );
    rig.finish().await;
}

#[tokio::test]
async fn a_user_message_shuts_out_nothing_it_names() {
    // /unknown is plain text, delivered; /clear, /help and a blank text are refused and recorded
    // nowhere, and main's Session is not replaced.
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;

    for (text, reason) in [
        ("/clear", Rejection::ChildNotWaiting),
        ("/help", Rejection::ChildNotWaiting),
        ("   ", Rejection::Blank),
    ] {
        let (_, answer) = rig.text(child, text);
        assert_eq!(rejected(&reply(answer).await), Some(reason), "{text:?}");
    }
    assert!(rig.recorded().is_empty(), "a refusal records nothing");
    assert_eq!(rig.follower.session().id(), rig.root, "/clear did not run");

    let (_, answer) = rig.text(child, "/unknown thing");
    assert!(is_accepted(&reply(answer).await));
    rig.follower
        .child_until(child, |s| user_texts(s).contains(&"/unknown thing".into()))
        .await;
    assert_eq!(rig.recorded().len(), 1);
    rig.finish().await;
}
