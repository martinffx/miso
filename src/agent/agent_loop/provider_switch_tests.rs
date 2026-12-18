//! Cross-provider `SetModel` against the real root loop, with a fake provider switch.
use super::harness::{HoldTool, LoopHarness};
use super::root_subagent_tests::ChildProvider;
use super::submission_tests::{finished_call, pending_approval};
use super::tests::rejection_of;
use super::*;
use crate::agent::protocol::{Decision, Outcome};
use crate::agent::types::event::Rejection;
use crate::agent::types::{Turn, TurnStatus};
use crate::auth::CredentialStatus;
use crate::config::ModelId;
use crate::config::ProviderId;
use crate::provider::types::{ProviderEvent, StopReason};
use crate::tool::Tool;
use futures::StreamExt;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

pub(super) const FINISH_FIRST: &str = "finish or stop the current turn first";

pub(super) type CallLog = Arc<Mutex<Vec<(&'static str, ModelId)>>>;

/// A provider that records `(name, model)` per call and answers, hangs or delegates.
struct Tagged {
    name: &'static str,
    log: CallLog,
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
    fn new(name: &'static str, log: &CallLog, behaviour: Behaviour) -> Self {
        Self {
            name,
            log: log.clone(),
            behaviour,
            calls: AtomicUsize::new(0),
        }
    }
}

impl Provider for Tagged {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        _: &crate::agent::projection::PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.log
            .lock()
            .unwrap()
            .push((self.name, settings.model.clone()));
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

pub(super) fn model(id: &str) -> ModelId {
    id.parse().unwrap()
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
}

pub(super) struct Switching {
    pub(super) harness: LoopHarness,
    pub(super) log: CallLog,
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
    let log = CallLog::default();
    let resolutions = Arc::new(AtomicUsize::new(0));
    let switch = ProviderSwitch::new(
        {
            let (log, resolutions) = (log.clone(), resolutions.clone());
            move |_| {
                resolutions.fetch_add(1, Ordering::SeqCst);
                let log = log.clone();
                Box::pin(async move {
                    match resolution {
                        Resolution::Succeeds(behaviour) => {
                            Ok(Tagged::new("switched", &log, behaviour))
                        }
                        Resolution::Fails => Err(AgentError::Other("refresh failed".into())),
                        Resolution::Stalls => futures::future::pending().await,
                        Resolution::Gated(gate, behaviour) => {
                            gate.notified().await;
                            Ok(Tagged::new("switched", &log, behaviour))
                        }
                    }
                })
            }
        },
        statuses,
    );
    let provider = Tagged::new("initial", &log, initial);
    let harness = LoopHarness::root_with_switch(switch, provider, child, tools);
    Switching {
        harness,
        log,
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

pub(super) fn inert_child() -> Arc<ChildProvider> {
    Arc::new(ChildProvider(mpsc::unbounded_channel().0))
}

/// Sends `text` as a submission and returns the receiver of its reply.
pub(super) fn submit(
    harness: &LoopHarness,
    text: &str,
) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
    harness.request(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    })
}

pub(super) async fn snapshot_with_model(harness: &mut LoopHarness, wanted: &ModelId) -> Session {
    harness
        .session_until(|session| super::harness::shown_model(session).as_ref() == Some(wanted))
        .await
}

/// Switches the Model and waits for the loop's reply. A root with no turns stores no Model and
/// writes no line, so the change restarts the Feed: the next Snapshot holds the Model.
pub(super) async fn switch_to(harness: &mut LoopHarness, wanted: ModelId) {
    let reply = reply_of(harness.request(Action::SetModel(wanted))).await;
    assert!(
        matches!(reply, crate::agent::protocol::Reply::Accepted { .. }),
        "{reply:?}"
    );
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
    sent: tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply>,
) -> Result<crate::agent::protocol::Outcome, crate::agent::types::event::Rejection> {
    use crate::agent::protocol::Reply;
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

/// Submits `text` and waits until its answer is finalized.
pub(super) async fn run_turn(harness: &mut LoopHarness, text: &str) {
    let before = harness.session().turns().len();
    submit(harness, text);
    harness
        .session_until(|session| {
            session.turns().len() >= before + 2
                && matches!(session.turns().last().map(|turn| &**turn),
                    Some(Turn::Assistant(t)) if t.status() == TurnStatus::Finalized)
        })
        .await;
}

async fn stored_model(harness: &LoopHarness) -> Option<ModelId> {
    let session = harness.record(harness.id).await;
    crate::agent::live_session::stored_model(&session).cloned()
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
        Tagged::new("initial", &CallLog::default(), Behaviour::Answer),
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
    use crate::agent::live_session::attach::Start;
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
    let id = crate::agent::protocol::QuestionId {
        session_id: s.harness.id,
        tool_item_id: uuid::Uuid::new_v4(),
    };
    let reply = s.harness.request(Action::QuestionResponse(
        crate::agent::protocol::QuestionResponse {
            id,
            reply: crate::agent::question::QuestionReply::Declined {},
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
async fn clear_keeps_the_switched_model_id() {
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(
        Behaviour::Answer,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    switch_to(&mut s.harness, picked.clone()).await;
    let old = s.harness.session().id();
    let id = submit(&s.harness, "/clear");
    answer(id).await.unwrap();
    s.harness.session_until(|session| session.id() != old).await;
    run_turn(&mut s.harness, "hello").await;
    assert_eq!(calls(&s.log), vec![("switched", picked)]);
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
) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
    let (reply, receiver) = crate::agent::protocol::ReplySender::channel();
    harness.send_command(Command::Request {
        request_id: uuid::Uuid::new_v4(),
        session_id: harness.id,
        reply,
        action: Action::SetModel(model),
    });
    receiver
}

async fn reply_of(
    receiver: tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply>,
) -> crate::agent::protocol::Reply {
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
        crate::agent::protocol::Reply::Rejected {
            reason: crate::agent::types::event::Rejection::SwitchCancelled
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
        crate::agent::protocol::Reply::Rejected {
            reason: crate::agent::types::event::Rejection::SwitchCancelled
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
        crate::agent::protocol::Reply::Rejected {
            reason: crate::agent::types::event::Rejection::SwitchCancelled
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
        crate::agent::protocol::Reply::Rejected {
            reason: crate::agent::types::event::Rejection::SwitchFailed(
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
        Tagged::new("initial", &CallLog::default(), Behaviour::Answer),
        inert_child(),
        Vec::new(),
    );
    let receiver = request_switch(&harness, model("openrouter/moonshotai/kimi-k3"));

    assert_eq!(
        reply_of(receiver).await,
        crate::agent::protocol::Reply::Rejected {
            reason: crate::agent::types::event::Rejection::ProviderUnavailable
        }
    );
}

#[tokio::test]
async fn a_mid_session_switch_from_responses_to_a_configured_chat_profile_preserves_history_and_tool_calls()
 {
    use crate::auth::SecretValue;
    use crate::config::{Endpoint, ProviderDefinition};
    use crate::provider::factory::{ActiveProvider, build_provider_from_definition};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let responses = MockServer::start().await;
    let chat = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    Mock::given(method("POST"))
        .respond_with(move |_request: &wiremock::Request| {
            let events = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                vec![
                    serde_json::json!({"type":"response.output_item.added","item":{
                        "type":"function_call","id":"call-1","call_id":"call-1","name":"echo"
                    }}),
                    serde_json::json!({"type":"response.output_item.done","item":{
                        "type":"function_call","id":"call-1","call_id":"call-1","name":"echo",
                        "arguments":"{}"
                    }}),
                    serde_json::json!({"type":"response.completed"}),
                ]
            } else {
                vec![
                    serde_json::json!({"type":"response.output_text.delta","delta":"done"}),
                    serde_json::json!({"type":"response.completed"}),
                ]
            };
            let body = events
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>();
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        })
        .mount(&responses)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer chat-token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
                     data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                ),
        )
        .expect(1)
        .mount(&chat)
        .await;

    let responses_provider = Arc::new(
        build_provider_from_definition(
            &ProviderDefinition::configured(
                format!("{}/v1", responses.uri()),
                Endpoint::Responses,
                "RESP_TOKEN",
            ),
            SecretValue::from("resp-token"),
            "responses",
            "responses",
        )
        .unwrap(),
    );
    let chat_provider = Arc::new(
        build_provider_from_definition(
            &ProviderDefinition::configured(
                format!("{}/v1", chat.uri()),
                Endpoint::chat_completions(),
                "CHAT_TOKEN",
            ),
            SecretValue::from("chat-token"),
            "chat",
            "chat",
        )
        .unwrap(),
    );
    let switch = ProviderSwitch::<Arc<ActiveProvider>>::new(
        {
            let chat = chat_provider.clone();
            move |provider: ProviderId| {
                let chat = chat.clone();
                Box::pin(async move {
                    if provider.as_str() == "chat" {
                        Ok(chat)
                    } else {
                        Err(AgentError::Other(format!("unexpected provider {provider}")))
                    }
                })
            }
        },
        Vec::new,
    );
    let hold = HoldTool::new("echo").output("echo-output");
    hold.release.notify_one();
    let mut harness = LoopHarness::root_with_switch(
        switch,
        responses_provider,
        inert_child(),
        vec![Arc::new(hold) as Arc<dyn Tool>],
    );
    run_turn(&mut harness, "hello").await;

    switch_to(&mut harness, model("chat/chat-model")).await;
    run_turn(&mut harness, "next").await;

    let requests = chat.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    let messages = serde_json::to_string(&body["messages"]).unwrap();
    assert!(messages.contains("hello"), "{messages}");
    assert!(messages.contains("echo"), "{messages}");
    assert!(messages.contains("echo-output"), "{messages}");
    assert!(messages.contains("next"), "{messages}");
}
