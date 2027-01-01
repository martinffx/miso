//! A Subagent's side of a message: how the user's text loads there and main's does not, that the
//! Subagent's log holds an `Accepted` reply under the message's Request ID, and that no User Turn
//! it logs is ever Pending. Each test drives a real coordinator and reads what comes back as Child
//! Events, what the model was asked, and the Subagent's log.

use super::*;
use crate::agent_loop::harness::follower::Follower;
use crate::subagents::delivery::{Delivery, answered};
use crate::subagents::{
    ChildEvent, Confirmation, CoordinatorConfig, LaunchContext, SpawnRequest, SubagentCoordinator,
    SubagentHandle,
};
use futures::Stream;
use miso_core::definitions::AgentCatalog;
use miso_core::projection::PromptProjection;
use miso_core::protocol::{Message, PreparationFailure, PreparationFailureReason, Sender};
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use miso_core::types::event::SessionEvent;
use miso_core::types::{RunOutcome, SkillRequest, UserTurn, UserTurnStatus};
use miso_session::read_log;
use miso_session::{LiveSession, StartupSessionMode};
use miso_tools::SharedAdmission;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(5);

/// Delivers `message` to Subagent `id` and answers at once: the coordinator's `deliver` seam is
/// test-only, so the tests build it on production `begin_delivery` here.
async fn deliver(handle: &SubagentHandle, id: Uuid, message: Message) -> Delivery {
    answered(handle.begin_delivery(id, message)).await
}

/// One scripted model call: the text it answers once its gate, if it has one, opens.
struct Call {
    text: &'static str,
    gate: Option<oneshot::Receiver<()>>,
}

fn says(text: &'static str) -> Call {
    Call { text, gate: None }
}

/// A call whose stream produces nothing until the sender fires.
fn says_after(text: &'static str) -> (Call, oneshot::Sender<()>) {
    let (open, gate) = oneshot::channel();
    (
        Call {
            text,
            gate: Some(gate),
        },
        open,
    )
}

/// What the model was asked in one call.
struct Asked {
    turns: String,
    system: String,
    tools: Vec<String>,
}

/// Answers one scripted call per request and records what each was asked. A call past the script
/// never yields, so a loop that asks once too often is seen as a call that started.
struct Script {
    calls: Mutex<VecDeque<Call>>,
    asked: Arc<Mutex<Vec<Asked>>>,
    started: mpsc::UnboundedSender<()>,
}

impl Provider for Script {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let mut tools = prompt.tool_names();
        tools.sort();
        self.asked.lock().unwrap().push(Asked {
            turns: format!("{:?}", prompt.turns()),
            system: format!("{:?}", prompt.system_context()),
            tools,
        });
        let _ = self.started.send(());
        let Some(Call { text, gate }) = self.calls.lock().unwrap().pop_front() else {
            return Box::pin(futures::stream::pending());
        };
        let answer = futures::stream::iter([
            ProviderEvent::TextDelta(text.into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]);
        match gate {
            None => Box::pin(answer),
            Some(gate) => Box::pin(futures::StreamExt::flatten(futures::stream::once(
                async move {
                    let _ = gate.await;
                    answer
                },
            ))),
        }
    }
}

/// A tool that answers at once with `LOADED-<name>`, so a load that ran shows in the prompt.
struct Load(ToolDefinition);

impl Load {
    fn tool(name: &str) -> Arc<dyn Tool> {
        Arc::new(Self(ToolDefinition {
            name: name.into(),
            description: "test".into(),
            parameters: serde_json::json!({"type":"object"}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        }))
    }
}

#[async_trait::async_trait]
impl Tool for Load {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(
        &self,
        args: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        context.permission(GateRequest::new(args)).await?;
        Ok(format!("LOADED-{}", self.0.name).into())
    }
}

/// What a test varies about the Subagent it runs.
#[derive(Clone, Copy)]
struct Setup {
    /// Whether its registry holds the `read` and `skill` tools a load runs.
    loads: bool,
    /// The Agent Definition it runs as. `restricted` allows only `shell`.
    definition: &'static str,
}

const PLAIN: Setup = Setup {
    loads: true,
    definition: "general",
};

struct Rig {
    store: SessionStore,
    /// The root the Subagent's events are applied to, as main's loop does.
    root: LiveSession,
    owner: SubagentCoordinator,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    asked: Arc<Mutex<Vec<Asked>>>,
    started: mpsc::UnboundedReceiver<()>,
    handle: SubagentHandle,
    setup: Setup,
    child: Option<Uuid>,
    /// Whether main would wake for each `Finished` event, in order.
    woke: Vec<bool>,
    /// The latest preparation failures the Subagent's feed has shown.
    failures: Vec<PreparationFailure>,
    /// The running Subagent's own feed.
    follower: Option<Follower>,
    /// Last, so the directory outlives the logs the Live Sessions replay when they drop.
    _dir: tempfile::TempDir,
}

fn rig(calls: Vec<Call>, setup: Setup) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_owned(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let agents = dir.path().join("config/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("restricted.md"),
        "---\ndescription: shell only\ntools:\n  - shell\n---\nOnly run commands.\n",
    )
    .unwrap();
    let catalog = AgentCatalog::load(
        &dir.path().join("config/miso.toml"),
        dir.path(),
        &miso_core::config::ProviderTable::built_in(),
    );
    assert!(catalog.get("restricted").is_some(), "the definition loads");
    let config = CoordinatorConfig {
        env: miso_core::project::ClientEnv::default(),
        models: miso_core::model_catalog::ModelCatalog::empty(),
        delegating_session_id: root.session().id(),
        store: store.clone(),
        catalog: Arc::new(catalog),
        limits: ToolLimits::default(),
        admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
        max_concurrent: 4,
        shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(),
        auto_approval: None,
    };
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (started_tx, started) = mpsc::unbounded_channel();
    let script = Arc::new(Script {
        calls: Mutex::new(calls.into()),
        asked: asked.clone(),
        started: started_tx,
    });
    let (owner, events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            let script = script.clone();
            async move { Ok(script) }
        },
        root.feed_handle().children(),
    );
    let handle = owner.handle();
    Rig {
        store,
        root,
        owner,
        events,
        asked,
        started,
        handle,
        setup,
        child: None,
        woke: Vec::new(),
        failures: Vec::new(),
        follower: None,
        _dir: dir,
    }
}

impl Rig {
    async fn spawn(&mut self) -> Uuid {
        let mut tools = ToolRegistry::default();
        if self.setup.loads {
            tools
                .register_all(vec![Load::tool("read"), Load::tool("skill")])
                .unwrap();
        }
        tools.register_all(vec![Load::tool("shell")]).unwrap();
        let context = LaunchContext {
            settings: CallSettings::default(),
            mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
            instructions: InstructionSet::default(),
            tools: Arc::new(tools),
        };
        let request = SpawnRequest {
            definition: self.setup.definition.into(),
            assignment: "inspect".into(),
            label: "inspection".into(),
            spawn_tool_call_id: Uuid::new_v4().to_string(),
        };
        let id = self
            .handle
            .spawn(request, context)
            .await
            .unwrap()
            .child_session_id;
        self.child = Some(id);
        id
    }

    /// The next event `pick` takes, skipping the rest. Every event reaches the root first, as
    /// main's loop does, and what the Subagent's feed shows of a failed load is kept.
    async fn event<T>(&mut self, mut pick: impl FnMut(&ChildEvent) -> Option<T>) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                let event = self.events.recv().await.expect("the coordinator is alive");
                let found = pick(&event);
                let finished = matches!(event, ChildEvent::Finished { .. });
                let started = matches!(event, ChildEvent::Started { .. });
                let woke = forward_child_event(event, &mut self.root, &LoopRules::None);
                if finished {
                    self.woke.push(woke);
                }
                let failures = &mut self.failures;
                let mut keep = |session: &Session| {
                    let shown = session.live().preparation_failures();
                    if !shown.is_empty() {
                        *failures = shown.into_iter().collect();
                    }
                };
                if started
                    && let Some(id) = self.child
                    && let Some(feed) = self.root.feed_handle().children().get(id)
                {
                    self.follower = Some(Follower::attach(feed));
                }
                if let Some(follower) = &mut self.follower {
                    if finished {
                        // Every version up to the one that settled it.
                        follower
                            .session_until(|session| {
                                keep(session);
                                session.delegation().is_some_and(|run| run.is_settled())
                            })
                            .await;
                        self.follower = None;
                    } else {
                        keep(&follower.session());
                    }
                }
                if let Some(found) = found {
                    return found;
                }
            }
        })
        .await
        .expect("the event arrives")
    }

    /// The Session a Subagent finished with.
    async fn finished(&mut self) -> Session {
        self.event(|event| match event {
            ChildEvent::Finished { result, .. } => Some(result.as_ref().unwrap().clone()),
            _ => None,
        })
        .await
    }

    async fn call_started(&mut self) {
        tokio::time::timeout(WAIT, self.started.recv())
            .await
            .expect("a model call starts")
            .unwrap();
    }

    fn calls_made(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    /// What the model was asked in its last call.
    fn last_turns(&self) -> String {
        self.asked.lock().unwrap().last().unwrap().turns.clone()
    }

    /// The Subagent's log lines that carry `id`.
    async fn lines_of(&self, id: Uuid, child: Uuid) -> Vec<SessionEvent> {
        self.owner.flush_children().await;
        let path = self
            .store
            .child_log_path(self.owner.delegating_session_id, child);
        read_log(&path)
            .unwrap()
            .into_iter()
            .filter(|line| line.request_id == Some(id))
            .map(|line| line.event)
            .collect()
    }

    /// No User Turn is Pending in the Subagent's log wherever it is cut, so a crash leaves
    /// nothing that would refuse the next message.
    async fn assert_never_pending(&self, child: Uuid) {
        self.owner.flush_children().await;
        let log = self
            .store
            .child_log_path(self.owner.delegating_session_id, child);
        let bytes = std::fs::read(&log).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut replayed = 0;
        for (cut, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'\n') {
            let prefix = dir.path().join(format!("cut-{cut}.jsonl"));
            std::fs::write(&prefix, &bytes[..=cut]).unwrap();
            let Some(session) = miso_session::replay_log(&prefix).unwrap() else {
                continue;
            };
            replayed += 1;
            assert_eq!(
                session.pending_user_turn_id(),
                None,
                "a Pending User Turn after {cut} bytes"
            );
        }
        assert!(replayed > 0, "some prefix replayed");
    }
}

fn main_says(text: &str) -> Message {
    Message {
        id: Uuid::new_v4(),
        text: text.into(),
        from: Sender::Main,
    }
}

fn user_says(text: &str) -> Message {
    Message {
        id: Uuid::new_v4(),
        text: text.into(),
        from: Sender::User { skill: None },
    }
}

fn user_runs_skill(text: &str) -> Message {
    Message {
        id: Uuid::new_v4(),
        text: text.into(),
        from: Sender::User {
            skill: Some(SkillRequest {
                name: "review".into(),
                arguments: String::new(),
            }),
        },
    }
}

/// How a message reaches the Subagent.
#[derive(Clone, Copy, Debug)]
enum Path {
    /// The Subagent is running: its loop takes the message into the open Assignment.
    Steered,
    /// The Subagent is idle: its restart opens an Assignment on one message.
    Started,
    /// The Subagent is ending: messages wait, then one restart opens an Assignment on them all.
    Held,
}

/// What a test reads after a Subagent has taken messages and answered them.
struct Run {
    rig: Rig,
    id: Uuid,
    ended: Session,
}

/// Sends `messages` to a Subagent along `path`, waits for it to finish, and checks that nothing
/// Pending was ever in its log.
async fn run(path: Path, setup: Setup, messages: &[Message]) -> Run {
    let (first, gate) = match path {
        Path::Steered => {
            let (call, open) = says_after("first");
            (call, Some(open))
        }
        Path::Started | Path::Held => (says("first"), None),
    };
    // A loading turn is answered by a call of its own, once its load is done.
    let mut rig = rig(
        vec![first, says("second"), says("third"), says("fourth")],
        setup,
    );
    let id = rig.spawn().await;
    match path {
        Path::Steered => {
            rig.call_started().await;
            for message in messages {
                let delivery = deliver(&rig.handle, id, message.clone()).await;
                assert_eq!(delivery, Delivery::Steered);
            }
            gate.unwrap().send(()).unwrap();
        }
        Path::Started => {
            rig.finished().await;
            rig.handle.confirm(id, Confirmation::Imported);
            let [message] = messages else {
                panic!("one message starts an idle Subagent");
            };
            let delivery = deliver(&rig.handle, id, message.clone()).await;
            assert_eq!(delivery, Delivery::Started);
        }
        Path::Held => {
            rig.finished().await;
            for message in messages {
                let delivery = deliver(&rig.handle, id, message.clone()).await;
                assert_eq!(delivery, Delivery::Held);
            }
            rig.handle.confirm(id, Confirmation::Imported);
        }
    }
    let ended = rig.finished().await;
    rig.assert_never_pending(id).await;
    Run { rig, id, ended }
}

/// The items' text of every User Turn whose text names a `MARK`, in Session order.
fn marked_turns(session: &Session) -> Vec<Vec<String>> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .filter(|turn| turn.text().contains("MARK"))
        .map(|turn| {
            turn.items()
                .iter()
                .map(|item| item.text().to_owned())
                .collect()
        })
        .collect()
}

fn user_turn<'a>(session: &'a Session, marker: &str) -> &'a UserTurn {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .find(|turn| turn.text().contains(marker))
        .unwrap_or_else(|| panic!("no User Turn names {marker}"))
}

fn loaded(turn: &UserTurn) -> Vec<String> {
    turn.tool_items()
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect()
}

async fn assert_loaded(path: Path, message: Message, tool: &str) {
    let Run { rig, ended, .. } = run(path, PLAIN, &[message]).await;
    let turn = user_turn(&ended, "MARK");
    assert_eq!(loaded(turn), [tool], "{path:?}");
    assert_eq!(turn.status(), UserTurnStatus::Done, "{path:?}");
    let sent = rig.last_turns();
    assert!(sent.contains(&format!("LOADED-{tool}")), "{path:?}: {sent}");
    assert!(rig.failures.is_empty(), "{path:?}: {:?}", rig.failures);
}

#[tokio::test]
async fn a_users_file_loads_in_a_running_subagent() {
    assert_loaded(Path::Steered, user_says("MARK see @notes.txt"), "read").await;
}

#[tokio::test]
async fn a_users_file_loads_in_a_restarted_subagent() {
    assert_loaded(Path::Started, user_says("MARK see @notes.txt"), "read").await;
}

#[tokio::test]
async fn a_users_skill_loads_in_a_running_subagent() {
    assert_loaded(Path::Steered, user_runs_skill("MARK check it"), "skill").await;
}

#[tokio::test]
async fn a_users_skill_loads_in_a_restarted_subagent() {
    assert_loaded(Path::Started, user_runs_skill("MARK check it"), "skill").await;
}

#[tokio::test]
async fn main_and_the_user_never_share_a_user_turn_in_either_order() {
    for path in [Path::Steered, Path::Held] {
        for main_first in [true, false] {
            let (main, user) = (main_says("MARK-MAIN"), user_says("MARK-USER @notes.txt"));
            let messages = if main_first {
                [main, user]
            } else {
                [user, main]
            };
            let Run { ended, .. } = run(path, PLAIN, &messages).await;
            let case = format!("{path:?}, main first: {main_first}");

            let (main, user) = (
                user_turn(&ended, "MARK-MAIN"),
                user_turn(&ended, "MARK-USER"),
            );
            assert_ne!(main.id(), user.id(), "{case}");
            assert_eq!(loaded(main), Vec::<String>::new(), "{case}");
            assert_eq!(loaded(user), ["read"], "{case}");
        }
    }
}

#[tokio::test]
async fn a_failed_load_leaves_mains_text_in_the_prompt_in_either_order() {
    let no_tools = Setup {
        loads: false,
        ..PLAIN
    };
    for path in [Path::Steered, Path::Held] {
        for main_first in [true, false] {
            let (main, user) = (main_says("MARK-MAIN"), user_says("MARK-USER @notes.txt"));
            let messages = if main_first {
                [main, user]
            } else {
                [user, main]
            };
            let Run { rig, ended, .. } = run(path, no_tools, &messages).await;
            let case = format!("{path:?}, main first: {main_first}");

            let sent = rig.last_turns();
            assert!(sent.contains("MARK-MAIN"), "{case}: {sent}");
            assert!(!sent.contains("MARK-USER"), "{case}: {sent}");
            assert_eq!(marked_turns(&ended), [["MARK-MAIN"]], "{case}");
            assert_eq!(
                rig.failures,
                [PreparationFailure {
                    token: "@notes.txt".into(),
                    reason: PreparationFailureReason::ReadFailed,
                }],
                "{case}: the Subagent's feed shows it"
            );
        }
    }
}

#[tokio::test]
async fn a_restart_opened_only_by_a_failed_load_settles_cancelled_without_waking_main() {
    let no_tools = Setup {
        loads: false,
        ..PLAIN
    };
    let Run { rig, ended, .. } =
        run(Path::Started, no_tools, &[user_says("MARK @notes.txt")]).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: String::new()
        })
    );
    assert_eq!(rig.woke, [true, false], "only the first result wakes main");
    assert_eq!(rig.calls_made(), 1, "nothing asked the model again");
    assert_eq!(
        rig.failures.first().map(|failure| failure.reason),
        Some(PreparationFailureReason::ReadFailed)
    );
}

#[tokio::test]
async fn a_definition_that_allows_no_read_fails_a_users_file_and_skill_and_keeps_mains_text() {
    let restricted = Setup {
        definition: "restricted",
        ..PLAIN
    };
    let messages = [
        main_says("MARK-MAIN"),
        user_says("MARK-FILE @notes.txt"),
        user_runs_skill("MARK-SKILL"),
    ];
    let Run { rig, ended, .. } = run(Path::Held, restricted, &messages).await;

    assert_eq!(marked_turns(&ended), [["MARK-MAIN"]]);
    assert!(rig.last_turns().contains("MARK-MAIN"));
    let reasons: Vec<_> = rig.failures.iter().map(|failure| failure.reason).collect();
    assert_eq!(
        reasons,
        [
            PreparationFailureReason::ReadFailed,
            PreparationFailureReason::SkillLoadFailed
        ]
    );
}

#[tokio::test]
async fn mixed_held_messages_open_one_assignment_with_loading_text_kept_apart() {
    let messages = [
        main_says("MARK-A"),
        user_says("MARK-B @notes.txt"),
        main_says("MARK-C"),
        user_says("MARK-D"),
        user_runs_skill("MARK-E"),
    ];
    let Run { ended, .. } = run(Path::Held, PLAIN, &messages).await;

    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
    assert_eq!(
        marked_turns(&ended),
        [
            vec!["MARK-A"],
            vec!["MARK-B @notes.txt"],
            vec!["MARK-C", "MARK-D"],
            vec!["MARK-E"]
        ]
    );
    assert_eq!(loaded(user_turn(&ended, "MARK-B")), ["read"]);
    assert_eq!(loaded(user_turn(&ended, "MARK-E")), ["skill"]);
    assert!(loaded(user_turn(&ended, "MARK-A")).is_empty());
    assert!(loaded(user_turn(&ended, "MARK-C")).is_empty());
    assert!(
        ended
            .turns()
            .iter()
            .filter_map(|turn| turn.as_user())
            .all(|turn| turn.status() == UserTurnStatus::Done)
    );
}

/// What the Subagent's log holds under `message`: lines, none of them a refusal.
async fn accepted(rig: &Rig, child: Uuid, message: &Message) -> usize {
    let lines = rig.lines_of(message.id, child).await;
    assert!(
        !lines.is_empty()
            && !lines
                .iter()
                .any(|e| matches!(e, SessionEvent::Rejected { .. })),
        "{lines:?}"
    );
    lines.len()
}

#[tokio::test]
async fn a_steered_message_is_accepted_under_its_request_id_and_a_repeat_adds_nothing() {
    let message = main_says("MARK-ONCE");
    let (first, open) = says_after("first");
    let mut rig = rig(vec![first, says("second")], PLAIN);
    let id = rig.spawn().await;
    rig.call_started().await;

    assert_eq!(
        deliver(&rig.handle, id, message.clone()).await,
        Delivery::Steered
    );
    // Taken, and visible in the log, before the model's first call ends.
    let lines = tokio::time::timeout(WAIT, async {
        loop {
            let lines = rig.lines_of(message.id, id).await;
            if !lines.is_empty() {
                return lines.len();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Subagent logs the message under its Request ID");
    assert_eq!(
        deliver(&rig.handle, id, message.clone()).await,
        Delivery::Steered
    );
    open.send(()).unwrap();
    let ended = rig.finished().await;

    assert_eq!(accepted(&rig, id, &message).await, lines);
    assert_eq!(marked_turns(&ended), [["MARK-ONCE"]]);
    rig.assert_never_pending(id).await;
}

#[tokio::test]
async fn a_started_message_is_accepted_under_its_request_id_and_a_repeat_opens_nothing() {
    let message = main_says("MARK-ONCE");
    let Run { rig, id, ended } = run(Path::Started, PLAIN, std::slice::from_ref(&message)).await;
    let lines = accepted(&rig, id, &message).await;
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);

    rig.handle.confirm(id, Confirmation::Imported);
    let again = deliver(&rig.handle, id, message.clone()).await;

    assert!(matches!(again, Delivery::Refused(_)), "{again:?}");
    assert_eq!(accepted(&rig, id, &message).await, lines);
    let reopened = rig
        .store
        .read_child(rig.owner.delegating_session_id, id)
        .unwrap();
    assert_eq!(
        reopened.session.delegation().unwrap().assignment_number(),
        1
    );
}

#[tokio::test]
async fn each_held_message_is_accepted_under_its_own_request_id() {
    let messages = [main_says("MARK-A"), user_says("MARK-B @notes.txt")];
    let Run { rig, id, .. } = run(Path::Held, PLAIN, &messages).await;

    for message in &messages {
        accepted(&rig, id, message).await;
    }
    assert_ne!(messages[0].id, messages[1].id);
}

#[tokio::test]
async fn an_agent_name_in_the_users_text_is_not_read_as_a_file() {
    // No `read` tool: a file reference would fail and remove the turn.
    let no_tools = Setup {
        loads: false,
        ..PLAIN
    };
    for path in [Path::Steered, Path::Started] {
        let Run { rig, ended, .. } =
            run(path, no_tools, &[user_says("MARK ask @general to look")]).await;

        assert_eq!(
            marked_turns(&ended),
            [["MARK ask @general to look"]],
            "{path:?}"
        );
        assert!(rig.last_turns().contains("MARK ask @general"), "{path:?}");
        assert!(rig.failures.is_empty(), "{path:?}: {:?}", rig.failures);
    }
}

#[tokio::test]
async fn a_subagents_tool_names_and_system_prompt_are_the_same_whoever_wrote_to_it() {
    let messages = [main_says("MARK-MAIN"), user_says("MARK-USER @notes.txt")];
    let Run { rig, .. } = run(Path::Held, PLAIN, &messages).await;

    let asked = rig.asked.lock().unwrap();
    assert!(asked.len() >= 2);
    for call in asked.iter() {
        assert_eq!(call.tools, ["read", "shell", "skill"]);
        assert_eq!(call.system, asked[0].system);
    }
}
