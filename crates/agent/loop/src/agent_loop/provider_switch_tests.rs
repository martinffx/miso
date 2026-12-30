//! Cross-provider `SetModel` against the real root loop, with a fake provider switch.
use super::harness::HoldTool;
use super::harness::LoopHarness;
pub(super) use super::harness::turns::{
    ChildProvider, inert_child, model, run_turn, submit, switch_to,
};
use super::submission_tests::{finished_call, pending_approval};
use super::tests::rejection_of;
use super::*;
use crate::fake_providers::FakeProviders;
use futures::StreamExt;
use miso_core::config::ModelId;
use miso_core::config::ProviderId;
use miso_core::credentials::CredentialStatus;
use miso_core::protocol::{Decision, Outcome};
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::tool::Tool;
use miso_core::types::Turn;
use miso_core::types::event::Rejection;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

pub(super) const FINISH_FIRST: &str = "finish or stop the current turn first";

pub(super) type CallLog = Arc<Mutex<Vec<(&'static str, ModelId)>>>;

/// The System Context each call carried, in call order.
pub(super) type PromptLog = Arc<Mutex<Vec<String>>>;

/// A provider that records `(name, model)` and the System Context per call, and answers, hangs
/// or delegates.
struct Tagged {
    name: &'static str,
    log: CallLog,
    prompts: PromptLog,
    behaviour: Behaviour,
    calls: AtomicUsize,
}

#[derive(Clone, Copy)]
pub(super) enum Behaviour {
    Answer,
    Hang,
    /// Spawn a subagent on the first call, then answer.
    Delegate,
    /// Stream one text delta, then stay pending.
    TextThenHang,
    /// Ask for the approval-gated `shell` tool, then end the stream.
    CallShell,
}

impl Tagged {
    fn new(name: &'static str, log: &CallLog, prompts: &PromptLog, behaviour: Behaviour) -> Self {
        Self {
            name,
            log: log.clone(),
            prompts: prompts.clone(),
            behaviour,
            calls: AtomicUsize::new(0),
        }
    }
}

impl Provider for Tagged {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        projection: &miso_core::projection::PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.log
            .lock()
            .unwrap()
            .push((self.name, settings.model.clone()));
        self.prompts
            .lock()
            .unwrap()
            .push(projection.system_context().rendered().to_owned());
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        let events = match self.behaviour {
            Behaviour::Hang => return futures::future::pending().await,
            Behaviour::Delegate if first => vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "item".into(),
                    call_id: "call".into(),
                    name: "subagent".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "item".into(),
                    arguments:
                        r#"{"action":"start","description":"inspection","prompt":"inspect"}"#.into(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
            Behaviour::TextThenHang => {
                return Box::pin(
                    futures::stream::iter([ProviderEvent::TextDelta("partial".into())])
                        .chain(futures::stream::pending()),
                );
            }
            Behaviour::CallShell => finished_call("shell", r#"{"command":"pwd"}"#),
            Behaviour::Answer | Behaviour::Delegate => vec![
                ProviderEvent::TextDelta("ok".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
        };
        Box::pin(futures::stream::iter(events))
    }
}

fn provider(name: &str) -> ProviderId {
    ProviderId::new(name).unwrap()
}

fn statuses() -> Vec<(ProviderId, CredentialStatus)> {
    vec![
        (provider("openai"), CredentialStatus::Available),
        (provider("openrouter"), CredentialStatus::Available),
    ]
}

/// What the fake resolver does when asked for a provider.
#[derive(Clone, Copy)]
pub(super) enum Resolution {
    Succeeds(Behaviour),
    Fails,
    /// Never completes.
    Stalls,
    /// Succeeds once the gate is notified.
    Gated(&'static tokio::sync::Notify, Behaviour),
    /// Fails once the gate is notified.
    GatedFails(&'static tokio::sync::Notify),
}

pub(super) struct Switching {
    pub(super) harness: LoopHarness,
    pub(super) log: CallLog,
    /// The System Context of every call, in call order.
    pub(super) prompts: PromptLog,
    pub(super) resolutions: Arc<AtomicUsize>,
}

pub(super) fn switching(
    initial: Behaviour,
    resolution: Resolution,
    child: Arc<impl Provider + Send + Sync + 'static>,
) -> Switching {
    switching_with_tools(initial, resolution, child, Vec::new())
}

pub(super) fn switching_with_tools(
    initial: Behaviour,
    resolution: Resolution,
    child: Arc<impl Provider + Send + Sync + 'static>,
    tools: Vec<Arc<dyn Tool>>,
) -> Switching {
    switching_in(initial, resolution, child, tools, None)
}

/// As `switching`, in a root whose Workspace Root exists, so a `/reload` rebuilds the workspace
/// tools instead of failing on a missing root. Its loaded config saves `model`, so a reload
/// leaves the Model alone.
pub(super) fn switching_in_workspace(
    initial: Behaviour,
    resolution: Resolution,
    child: Arc<impl Provider + Send + Sync + 'static>,
    model: ModelId,
) -> Switching {
    switching_in(initial, resolution, child, Vec::new(), Some(model))
}

/// `model` is what the root's loaded config saves; `None` keeps the Session at the harness's fixed
/// test origin, which no `/reload` can build workspace tools from.
fn switching_in(
    initial: Behaviour,
    resolution: Resolution,
    child: Arc<impl Provider + Send + Sync + 'static>,
    tools: Vec<Arc<dyn Tool>>,
    model: Option<ModelId>,
) -> Switching {
    let log = CallLog::default();
    let prompts = PromptLog::default();
    let resolutions = Arc::new(AtomicUsize::new(0));
    let switch = FakeProviders::switch(
        {
            let (log, prompts, resolutions) = (log.clone(), prompts.clone(), resolutions.clone());
            move |_| {
                resolutions.fetch_add(1, Ordering::SeqCst);
                let (log, prompts) = (log.clone(), prompts.clone());
                Box::pin(async move {
                    match resolution {
                        Resolution::Succeeds(behaviour) => {
                            Ok(Tagged::new("switched", &log, &prompts, behaviour))
                        }
                        Resolution::Fails => Err(AgentError::Other("refresh failed".into())),
                        Resolution::Stalls => futures::future::pending().await,
                        Resolution::Gated(gate, behaviour) => {
                            gate.notified().await;
                            Ok(Tagged::new("switched", &log, &prompts, behaviour))
                        }
                        Resolution::GatedFails(gate) => {
                            gate.notified().await;
                            Err(AgentError::Other("refresh failed".into()))
                        }
                    }
                })
            }
        },
        statuses,
    );
    let provider = Tagged::new("initial", &log, &prompts, initial);
    let harness = match model {
        Some(model) => LoopHarness::root_with_switch_in_workspace(switch, provider, child, model),
        None => LoopHarness::root_with_switch(switch, provider, child, tools),
    };
    Switching {
        harness,
        log,
        prompts,
        resolutions,
    }
}

pub(super) async fn resolution_started(s: &Switching) {
    tokio::time::timeout(WAIT, async {
        while s.resolutions.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the provider switch began resolving");
}

pub(super) async fn snapshot_with_model(harness: &mut LoopHarness, wanted: &ModelId) -> Session {
    harness
        .session_until(|session| super::harness::shown_model(session).as_ref() == Some(wanted))
        .await
}

/// The text of the Agent's error, once it publishes one.
pub(super) async fn error_text(harness: &mut LoopHarness) -> String {
    harness
        .session_until(|session| session.live().error().is_some())
        .await
        .live()
        .error()
        .unwrap()
        .to_string()
}

/// What a submission became: its outcome, or why the Agent refused it.
pub(super) async fn answer(
    sent: tokio::sync::oneshot::Receiver<miso_core::protocol::Reply>,
) -> Result<miso_core::protocol::Outcome, miso_core::types::event::Rejection> {
    use miso_core::protocol::Reply;
    let reply = tokio::time::timeout(Duration::from_secs(3), sent)
        .await
        .expect("a reply arrives")
        .expect("the reply is sent");
    match reply {
        Reply::Accepted {
            outcome: Some(outcome),
            ..
        } => Ok(outcome),
        Reply::Rejected { reason } => Err(reason),
        other => panic!("a submission is accepted with an outcome or rejected, got {other:?}"),
    }
}

async fn stored_model(harness: &LoopHarness) -> Option<ModelId> {
    let session = harness.record(harness.id).await;
    miso_core::session_log::stored_model(&session).cloned()
}

pub(super) fn calls(log: &CallLog) -> Vec<(&'static str, ModelId)> {
    log.lock().unwrap().clone()
}

#[tokio::test]
async fn the_next_stream_after_a_switch_uses_the_new_provider_and_model() {
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(
        Behaviour::Answer,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    switch_to(&mut s.harness, picked.clone()).await;
    run_turn(&mut s.harness, "hello").await;
    assert_eq!(calls(&s.log), vec![("switched", picked)]);
}

#[tokio::test]
async fn the_snapshot_and_the_store_carry_the_new_model_id() {
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(
        Behaviour::Answer,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    run_turn(&mut s.harness, "hello").await;
    assert_ne!(stored_model(&s.harness).await, Some(picked.clone()));
    s.harness.send(Action::SetModel(picked.clone()));
    snapshot_with_model(&mut s.harness, &picked).await;
    assert_eq!(stored_model(&s.harness).await, Some(picked));
}

#[tokio::test]
async fn a_failed_resolution_changes_nothing_and_reports_the_error() {
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(Behaviour::Answer, Resolution::Fails, inert_child());
    run_turn(&mut s.harness, "hello").await;
    let before = stored_model(&s.harness).await;
    s.harness.send(Action::SetModel(picked));
    assert_eq!(
        error_text(&mut s.harness).await,
        "could not switch to openrouter: credentials unavailable"
    );
    assert_eq!(stored_model(&s.harness).await, before);
    run_turn(&mut s.harness, "again").await;
    let calls = calls(&s.log);
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|(name, _)| *name == "initial"));
    assert_eq!(calls[0].1, calls[1].1);
}

#[tokio::test]
async fn a_cross_provider_switch_without_a_provider_switch_fails_as_unavailable() {
    let mut harness = LoopHarness::root(
        Tagged::new(
            "initial",
            &CallLog::default(),
            &PromptLog::default(),
            Behaviour::Answer,
        ),
        inert_child(),
        Vec::new(),
    );
    harness.send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    assert_eq!(
        error_text(&mut harness).await,
        "provider switching is unavailable"
    );
}

#[tokio::test]
async fn a_cross_provider_switch_mid_turn_is_refused_without_resolving() {
    let mut s = switching(
        Behaviour::Hang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    submit(&s.harness, "hello");
    tokio::time::timeout(WAIT, async {
        while calls(&s.log).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the provider was called");
    assert_cross_provider_refused_then_same_provider_applies(&mut s).await;
}

/// A cross-provider `SetModel` is refused without resolving; a same-provider one still applies.
async fn assert_cross_provider_refused_then_same_provider_applies(s: &mut Switching) {
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    assert_eq!(error_text(&mut s.harness).await, FINISH_FIRST);
    assert_eq!(s.resolutions.load(Ordering::SeqCst), 0);
    let same = model("openai/gpt-after");
    s.harness.send(Action::SetModel(same.clone()));
    snapshot_with_model(&mut s.harness, &same).await;
}

#[tokio::test]
async fn a_cross_provider_switch_while_streaming_is_refused_without_resolving() {
    let mut s = switching(
        Behaviour::TextThenHang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    submit(&s.harness, "hello");
    s.harness
        .session_until(|session| {
            matches!(session.turns().last().map(|turn| &**turn),
                Some(Turn::Assistant(t)) if t.response_text() == "partial")
        })
        .await;
    assert_cross_provider_refused_then_same_provider_applies(&mut s).await;
}

#[tokio::test]
async fn a_cross_provider_switch_with_an_approval_pending_is_refused_without_resolving() {
    let shell = Arc::new(HoldTool::new("shell").approval(pending_approval()));
    let mut s = switching_with_tools(
        Behaviour::CallShell,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
        vec![shell as Arc<dyn Tool>],
    );
    submit(&s.harness, "run it");
    s.harness
        .session_until(|session| !session.awaiting_approvals().is_empty())
        .await;
    assert_cross_provider_refused_then_same_provider_applies(&mut s).await;
}

#[tokio::test]
async fn shutdown_during_a_stalled_resolution_exits_with_the_session_unchanged() {
    let mut s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;
    s.harness.send_command(Command::Shutdown);
    let session = s.harness.run_ended().await.unwrap();
    assert_eq!(session.settings().model.provider(), provider("openai"));
    assert!(s.harness.store.read(s.harness.id).is_err());
}

#[tokio::test]
async fn a_client_attaches_to_the_feed_while_a_switch_is_suspended() {
    use miso_session::Start;
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;

    let attached = tokio::time::timeout(WAIT, s.harness.feed.attach(None))
        .await
        .expect("attach does not wait for the suspended loop")
        .unwrap();

    assert_eq!(attached.session_id, s.harness.id);
    assert!(matches!(attached.start, Start::Snapshot { .. }));
}

#[tokio::test]
async fn cancel_abandons_a_stalled_resolution_and_other_commands_are_refused_meanwhile() {
    let mut s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;
    let refused = submit(&s.harness, "hello");
    assert!(answer(refused).await.is_err());
    s.harness.send(s.harness.cancel_action());
    run_turn(&mut s.harness, "hello").await;
    assert_eq!(calls(&s.log).len(), 1);
    assert_eq!(calls(&s.log)[0].0, "initial");
}

#[tokio::test]
async fn a_child_decision_sent_during_a_stalled_resolution_is_answered_not_dropped() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;
    let tool_item_id = uuid::Uuid::new_v4();
    let reply = s.harness.request_to(
        uuid::Uuid::new_v4(),
        Action::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        },
    );
    assert!(rejection_of(reply).await.is_some());
}

#[tokio::test]
async fn a_root_decision_sent_during_a_stalled_resolution_is_rejected_so_it_can_be_offered_again() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;
    let tool_item_id = uuid::Uuid::new_v4();
    let reply = s.harness.request(Action::ToolApproval {
        tool_item_id,
        decision: Decision::Approve { note: None },
    });
    assert_eq!(rejection_of(reply).await, Some(Rejection::NotWaiting));
}

#[tokio::test]
async fn a_question_response_sent_during_a_stalled_resolution_is_refused_so_it_can_be_offered_again()
 {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;
    let id = miso_core::protocol::QuestionId {
        session_id: s.harness.id,
        tool_item_id: uuid::Uuid::new_v4(),
    };
    let reply = s.harness.request(Action::QuestionResponse(
        miso_core::protocol::QuestionResponse {
            id,
            reply: miso_core::question::QuestionReply::Declined {},
        },
    ));
    let Some(Rejection::QuestionFailed(message)) = rejection_of(reply).await else {
        panic!("the answer was not refused as a failed question");
    };
    assert!(
        message.contains("a provider switch is in progress"),
        "{message}"
    );
}

#[tokio::test]
async fn quit_is_accepted_during_a_stalled_resolution() {
    let mut s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;
    let quit = submit(&s.harness, "/quit");
    assert_eq!(answer(quit).await.unwrap(), Outcome::Exit);
    s.harness.send_command(Command::Shutdown);
    s.harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_child_launched_after_a_switch_inherits_the_new_provider() {
    let (launched, mut launches) = mpsc::unbounded_channel();
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(
        Behaviour::Answer,
        Resolution::Succeeds(Behaviour::Delegate),
        Arc::new(ChildProvider(launched)),
    );
    switch_to(&mut s.harness, picked.clone()).await;
    submit(&s.harness, "delegate");
    tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        s.harness.requested_providers(),
        vec!["openrouter".to_string()]
    );
}

#[tokio::test]
async fn a_switch_on_an_empty_session_with_no_record_writes_nothing() {
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(
        Behaviour::Answer,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    switch_to(&mut s.harness, picked.clone()).await;
    s.harness.flush().await;
    assert!(s.harness.store.latest().unwrap().is_none());
}

/// Sends `SetModel(model)` as a request and returns the receiver of its reply.
fn request_switch(
    harness: &LoopHarness,
    model: ModelId,
) -> tokio::sync::oneshot::Receiver<miso_core::protocol::Reply> {
    let (reply, receiver) = miso_core::protocol::ReplySender::channel();
    harness.send_command(Command::Request {
        request_id: uuid::Uuid::new_v4(),
        session_id: harness.id,
        reply,
        action: Action::SetModel(model),
    });
    receiver
}

async fn reply_of(
    receiver: tokio::sync::oneshot::Receiver<miso_core::protocol::Reply>,
) -> miso_core::protocol::Reply {
    tokio::time::timeout(WAIT, receiver)
        .await
        .expect("a reply arrives")
        .expect("the reply is sent")
}

#[tokio::test]
async fn a_cancelled_switch_request_is_rejected() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    let receiver = request_switch(&s.harness, model("openrouter/moonshotai/kimi-k3"));
    resolution_started(&s).await;
    s.harness.send(s.harness.cancel_action());

    assert_eq!(
        reply_of(receiver).await,
        miso_core::protocol::Reply::Rejected {
            reason: miso_core::types::event::Rejection::SwitchCancelled
        }
    );
}

#[tokio::test]
async fn a_switch_request_abandoned_by_shutdown_is_rejected() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    let receiver = request_switch(&s.harness, model("openrouter/moonshotai/kimi-k3"));
    resolution_started(&s).await;
    s.harness.send_command(Command::Shutdown);

    assert_eq!(
        reply_of(receiver).await,
        miso_core::protocol::Reply::Rejected {
            reason: miso_core::types::event::Rejection::SwitchCancelled
        }
    );
}

#[tokio::test]
async fn a_switch_request_in_flight_when_the_commands_close_is_rejected() {
    let mut s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    let receiver = request_switch(&s.harness, model("openrouter/moonshotai/kimi-k3"));
    resolution_started(&s).await;
    s.harness.close_commands();

    assert_eq!(
        reply_of(receiver).await,
        miso_core::protocol::Reply::Rejected {
            reason: miso_core::types::event::Rejection::SwitchCancelled
        }
    );
    s.harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_failed_switch_request_is_rejected_with_the_reason() {
    let mut s = switching(Behaviour::Answer, Resolution::Fails, inert_child());
    let receiver = request_switch(&s.harness, model("openrouter/moonshotai/kimi-k3"));

    assert_eq!(
        reply_of(receiver).await,
        miso_core::protocol::Reply::Rejected {
            reason: miso_core::types::event::Rejection::SwitchFailed(
                "could not switch to openrouter: credentials unavailable".into()
            )
        }
    );
    assert_eq!(
        error_text(&mut s.harness).await,
        "could not switch to openrouter: credentials unavailable"
    );
}

#[tokio::test]
async fn a_switch_request_refused_as_unavailable_is_rejected() {
    let harness = LoopHarness::root(
        Tagged::new(
            "initial",
            &CallLog::default(),
            &PromptLog::default(),
            Behaviour::Answer,
        ),
        inert_child(),
        Vec::new(),
    );
    let receiver = request_switch(&harness, model("openrouter/moonshotai/kimi-k3"));

    assert_eq!(
        reply_of(receiver).await,
        miso_core::protocol::Reply::Rejected {
            reason: miso_core::types::event::Rejection::ProviderUnavailable
        }
    );
}

// `/reload` held while a provider switch resolves.

/// A `/reload` for the harness's own root whose Instruction text is `instructions`, so the next
/// Provider Call's System Context shows it, and whose definition change names `changed_providers`.
/// It carries the config the root already shows, as a reload of a file the root follows would.
fn reload_for(
    harness: &LoopHarness,
    instructions: &str,
    changed_providers: Vec<ProviderId>,
) -> Command {
    use miso_core::instructions::{InstructionFile, InstructionScope, InstructionSet};
    use miso_core::project::{ClientEnv, Project, ProjectContext, SessionOrigin};
    let path = harness.config_path();
    let dir = path.parent().expect("the config has a directory");
    let config = harness
        .session()
        .live()
        .config()
        .expect("a harness root holds a loaded config")
        .clone();
    let context = ProjectContext {
        origin: SessionOrigin::new(dir.to_owned(), dir.to_owned()).unwrap(),
        project: Project::from_cwd(dir).unwrap(),
        env: ClientEnv::from_vars([("HOME", dir)]),
        instructions: InstructionSet::new(vec![InstructionFile::new(
            InstructionScope::RepositoryRoot,
            "reloaded",
            instructions,
        )]),
        skills: Default::default(),
        agents: Default::default(),
    };
    Command::Reload(Box::new(crate::reload::RootReload {
        config,
        prompt_modes: miso_core::prompt::PromptModeRegistry::built_in(),
        context: std::sync::Arc::new(context),
        tool_limits: Default::default(),
        shell_rules: Default::default(),
        config_mcp_rules: Default::default(),
        read_roots: Vec::new(),
        sandbox: std::sync::Arc::new(miso_tools::ShellSandbox::Off),
        max_children: 1,
        changed_providers,
    }))
}

fn gate() -> &'static tokio::sync::Notify {
    Box::leak(Box::new(tokio::sync::Notify::new()))
}

/// Whether the last Provider Call carried `text` in its System Context.
fn last_prompt_has(s: &Switching, text: &str) -> bool {
    s.prompts
        .lock()
        .unwrap()
        .last()
        .is_some_and(|prompt| prompt.contains(text))
}

/// Submits `text` and waits for its answer, sending it again while the loop refuses it as a
/// provider switch in progress, then waits for the answer to be finalized.
async fn run_turn_when_ready(harness: &mut LoopHarness, text: &str) {
    let before = harness.session().turns().len();
    tokio::time::timeout(WAIT, async {
        loop {
            let reply = submit(harness, text);
            match answer(reply).await {
                Ok(Outcome::UserTurn) => break,
                // Refused while the switch or the reload it held is still settling: send again.
                Err(Rejection::SwitchInProgress) | Err(Rejection::NotIdle) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(other) => panic!("the submission was refused: {other:?}"),
                Ok(other) => panic!("an unexpected outcome: {other:?}"),
            }
        }
    })
    .await
    .expect("the loop took the turn");
    harness
        .session_until(|session| {
            session.turns().len() >= before + 2
                && matches!(
                    session.turns().last().map(|turn| &**turn),
                    Some(Turn::Assistant(t)) if t.status() == miso_core::types::TurnStatus::Finalized
                )
        })
        .await;
}

#[tokio::test]
async fn a_reload_sent_while_a_switch_resolves_is_applied_once_the_switch_ends() {
    let gate = gate();
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching_in_workspace(
        Behaviour::Answer,
        Resolution::Gated(gate, Behaviour::Answer),
        inert_child(),
        picked.clone(),
    );
    run_turn(&mut s.harness, "hello").await;
    assert!(!last_prompt_has(&s, "first reload"));
    s.harness.send(Action::SetModel(picked));
    resolution_started(&s).await;

    s.harness
        .send_command(reload_for(&s.harness, "first reload", Vec::new()));
    gate.notify_one();
    // The switch ends, and the held reload is applied before the next Provider Call.
    run_turn_when_ready(&mut s.harness, "after").await;

    assert!(
        last_prompt_has(&s, "first reload"),
        "the reload sent while the switch resolved reached the next call"
    );
}

#[tokio::test]
async fn a_reload_queued_behind_one_that_switches_the_provider_is_applied_too() {
    let gate = gate();
    let mut s = switching_in_workspace(
        Behaviour::Answer,
        Resolution::Gated(gate, Behaviour::Answer),
        inert_child(),
        model("openai/gpt-6.2-sol"),
    );
    run_turn(&mut s.harness, "hello").await;
    // The provider this root is on changed, so the first reload rebuilds it through the switch.
    s.harness.send_command(reload_for(
        &s.harness,
        "first reload",
        vec![provider("openai")],
    ));
    resolution_started(&s).await;

    // The second reload, queued behind it, arrives while the switch resolves.
    s.harness
        .send_command(reload_for(&s.harness, "second reload", Vec::new()));
    gate.notify_one();
    run_turn_when_ready(&mut s.harness, "after").await;

    assert!(
        last_prompt_has(&s, "second reload"),
        "the reload queued behind the one that switched reached the next call"
    );
}

#[tokio::test]
async fn a_reload_sent_while_a_switch_resolves_is_applied_when_the_switch_fails() {
    let gate = gate();
    let mut s = switching_in_workspace(
        Behaviour::Answer,
        Resolution::GatedFails(gate),
        inert_child(),
        model("openai/gpt-6.2-sol"),
    );
    run_turn(&mut s.harness, "hello").await;
    s.harness
        .send(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    resolution_started(&s).await;

    s.harness
        .send_command(reload_for(&s.harness, "first reload", Vec::new()));
    gate.notify_one();
    assert_eq!(
        error_text(&mut s.harness).await,
        "could not switch to openrouter: credentials unavailable"
    );
    run_turn_when_ready(&mut s.harness, "after").await;

    assert!(
        last_prompt_has(&s, "first reload"),
        "the reload held across a failed switch reached the next call"
    );
}
