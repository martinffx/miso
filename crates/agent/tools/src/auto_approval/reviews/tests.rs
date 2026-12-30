use super::*;
use crate::tool::{ApprovalRequest, ShellApproval};
use chrono::Utc;
use futures::stream;
use miso_core::project::ClientEnv;
use miso_core::projection::PromptProjection;
use miso_core::provider::types::{
    CallPurpose, CallScope, DecisionAnswers, DecisionRequest, ProviderError, ProviderPause,
    RefusalReason, StopReason,
};
use miso_core::types::{
    AssistantTurn, Item, ResponseItem, ToolItem, ToolItemStatus, Turn, TurnStatus, UserTurn,
    UserTurnStatus, apply_decider,
};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::oneshot;
use uuid::Uuid;

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

fn model_id(raw: &str) -> ModelId {
    raw.parse().expect("valid test model id")
}

fn shell_approval(command: &str) -> ApprovalRequest {
    ApprovalRequest {
        title: "Run shell command".into(),
        details: json!({
            "command": command,
            "shell": "/bin/zsh",
            "workspace_root": "/repo",
            "timeout_ms": 30_000,
        }),
        subject: crate::tool::ApprovalSubject::Shell(ShellApproval {
            command: command.into(),
            offer: Vec::new(),
            justification: None,
        }),
    }
}

fn reviewing_session(commands: &[&str]) -> (Session, Vec<ItemId>) {
    let now = Utc::now();
    let mut items = Vec::with_capacity(commands.len() + 1);
    items.push(Item::Response(ResponseItem::for_test(
        "Running requested checks.",
    )));
    let mut ids = Vec::with_capacity(commands.len());
    for command in commands {
        let tool = ToolItem::fixture_gated(
            "shell",
            json!({ "command": command }).to_string(),
            ToolItemStatus::AwaitingApproval,
            json!({ "command": command }),
            shell_approval(command),
        );
        ids.push(tool.id());
        items.push(Item::Tool(tool));
    }
    let mut session = Session::with_turns_for_test(vec![
        Turn::User(UserTurn::for_test(
            Uuid::new_v4(),
            now,
            &["Run tests"],
            UserTurnStatus::Done,
        )),
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            now,
            items,
        )),
    ]);
    for &id in &ids {
        apply_decider(&mut session, |s| s.begin_review(id)).expect("begin_review");
    }
    (session, ids)
}

#[derive(Debug, Clone)]
struct RecordedCall {
    scope: CallScope,
    session_id: Uuid,
    settings: CallSettings,
    has_tools: bool,
    prompt_text: String,
}

enum ProviderAction {
    Events(Vec<ProviderEvent>),
    StallUntilDrop {
        entered: oneshot::Sender<()>,
        dropped: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    },
    DelayedEvents {
        delay: Duration,
        events: Vec<ProviderEvent>,
    },
    PendForever,
    /// A Provider Pause of `wait`, then `events`, then nothing more.
    Paused {
        wait: Duration,
        events: Vec<ProviderEvent>,
    },
    PauseUntilDrop {
        waiting: oneshot::Sender<()>,
        dropped: oneshot::Sender<()>,
    },
    NeverOpens,
    Panic(&'static str),
}

#[derive(Clone)]
struct FakeProvider {
    actions: Arc<Mutex<VecDeque<ProviderAction>>>,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    endpoint: ModelEndpoint,
    lookup_hangs: bool,
    decide_delay: Duration,
    decisions: Arc<Mutex<VecDeque<Result<DecisionAnswers, ProviderError>>>>,
    decision_requests: Arc<Mutex<Vec<(String, DecisionRequest)>>>,
}

impl FakeProvider {
    fn with_events(batches: Vec<Vec<ProviderEvent>>) -> Self {
        Self {
            actions: Arc::new(Mutex::new(
                batches.into_iter().map(ProviderAction::Events).collect(),
            )),
            calls: Arc::new(Mutex::new(Vec::new())),
            endpoint: ModelEndpoint::Responses,
            lookup_hangs: false,
            decide_delay: Duration::ZERO,
            decisions: Arc::new(Mutex::new(VecDeque::new())),
            decision_requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn with_actions(actions: Vec<ProviderAction>) -> Self {
        Self {
            actions: Arc::new(Mutex::new(actions.into())),
            calls: Arc::new(Mutex::new(Vec::new())),
            endpoint: ModelEndpoint::Responses,
            lookup_hangs: false,
            decide_delay: Duration::ZERO,
            decisions: Arc::new(Mutex::new(VecDeque::new())),
            decision_requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

struct DropSignal(Option<oneshot::Sender<()>>);
impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

impl Provider for FakeProvider {
    async fn model_endpoint(&self, _model: &str) -> ModelEndpoint {
        if self.lookup_hangs {
            std::future::pending::<()>().await;
        }
        self.endpoint
    }

    async fn decide(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        self.decision_requests
            .lock()
            .unwrap()
            .push((model.to_string(), request.clone()));
        tokio::time::sleep(self.decide_delay).await;
        self.decisions
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected decide call")
    }

    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let prompt_text = format!("{:?}", projection.turns());
        self.calls.lock().unwrap().push(RecordedCall {
            scope: scope.clone(),
            session_id: scope.session_id,
            settings: settings.clone(),
            has_tools: !projection.tool_definitions().is_empty(),
            prompt_text,
        });
        let action = self
            .actions
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected provider call");
        match action {
            ProviderAction::Events(events) => Box::pin(stream::iter(events)),
            ProviderAction::StallUntilDrop { entered, dropped } => {
                let _ = entered.send(());
                let guard = DropSignal(dropped.lock().unwrap().take());
                Box::pin(stream::unfold(guard, |guard| async move {
                    std::future::pending::<()>().await;
                    drop(guard);
                    None
                }))
            }
            ProviderAction::DelayedEvents { delay, events } => Box::pin(
                stream::once(async move {
                    tokio::time::sleep(delay).await;
                    stream::iter(events)
                })
                .flatten(),
            ),
            ProviderAction::PendForever => Box::pin(stream::pending()),
            ProviderAction::Paused { wait, events } => Box::pin(
                stream::once(async move { paused(Utc::now() + wait) })
                    .chain(
                        stream::once(async move {
                            tokio::time::sleep(wait).await;
                            stream::iter(events)
                        })
                        .flatten(),
                    )
                    .chain(stream::pending()),
            ),
            ProviderAction::PauseUntilDrop { waiting, dropped } => {
                let guard = DropSignal(Some(dropped));
                Box::pin(
                    stream::once(async { paused(Utc::now() + Duration::from_secs(60)) }).chain(
                        stream::once(async move {
                            let _guard = guard;
                            let _ = waiting.send(());
                            std::future::pending().await
                        }),
                    ),
                )
            }
            ProviderAction::NeverOpens => std::future::pending().await,
            ProviderAction::Panic(msg) => panic!("{msg}"),
        }
    }
}

fn paused(retry_at: chrono::DateTime<Utc>) -> ProviderEvent {
    ProviderEvent::Paused(ProviderPause {
        reason: RefusalReason::RateLimited,
        retry_at,
    })
}

struct FakeResolver {
    model: Option<ModelId>,
    resolve_fn: Box<dyn Fn(ProviderId) -> ResolveProviderFuture<FakeProvider> + Send + Sync>,
}

impl FakeResolver {
    fn ok(model: ModelId, provider: FakeProvider) -> Self {
        let provider = Arc::new(provider);
        Self {
            model: Some(model),
            resolve_fn: Box::new(move |_| {
                let provider = Arc::clone(&provider);
                Box::pin(async move { Ok(provider) })
            }),
        }
    }

    fn err(model: ModelId, message: &str) -> Self {
        let message = message.to_string();
        Self {
            model: Some(model),
            resolve_fn: Box::new(move |_| {
                let message = message.clone();
                Box::pin(async move { Err(AgentError::Other(message)) })
            }),
        }
    }

    fn unconfigured() -> Self {
        Self {
            model: None,
            resolve_fn: Box::new(|_| {
                Box::pin(async { Err(AgentError::Other("should not resolve".into())) })
            }),
        }
    }
}

impl ReviewResolver for FakeResolver {
    type Provider = FakeProvider;

    fn decision_model(&self) -> Option<ModelId> {
        self.model.clone()
    }

    fn resolve_provider(&self, provider: ProviderId) -> ResolveProviderFuture<FakeProvider> {
        (self.resolve_fn)(provider)
    }
}

#[tokio::test]
async fn approve_deny_and_escalate_json_produce_matching_rulings() {
    let model = model_id("openai/gpt-6-luna");
    let provider = FakeProvider::with_events(vec![
        vec![
            ProviderEvent::TextDelta("{\"ruling\":".into()),
            ProviderEvent::TextDelta("\"approve\"}".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
        vec![
            ProviderEvent::TextDelta(r#"{"ruling":"deny","reason":"deletes data"}"#.into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
        vec![
            ProviderEvent::TextDelta(
                r#"{"ruling":"escalate","reason":"needs confirmation"}"#.into(),
            ),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
    ]);
    let resolver = FakeResolver::ok(model.clone(), provider.clone());
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());

    let mut last_session_id = Uuid::nil();
    for (command, expected) in [
        ("cargo test", Ruling::Approve),
        (
            "rm -rf /tmp/x",
            Ruling::Deny(ReviewReason::parse("deletes data").unwrap()),
        ),
        (
            "git push",
            Ruling::Escalate(ReviewReason::parse("needs confirmation").unwrap()),
        ),
    ] {
        let (session, ids) = reviewing_session(&[command]);
        last_session_id = session.id();
        let id = ids[0];
        reviews.sync_with_permissions(&session, None, &resolver);
        assert!(!reviews.is_empty());
        let ticket = reviews.ticket(id).expect("active ticket");
        assert!(reviews.is_current(id, ticket));

        let (got_id, got_ticket, got_ruling) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
            .await
            .expect("review should complete");
        assert_eq!(got_id, id);
        assert_eq!(got_ticket, ticket);
        assert_eq!(got_ruling, expected);
        assert!(reviews.is_empty());
        assert!(!reviews.is_current(id, ticket));
    }

    let calls = provider.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].session_id, last_session_id);
    assert_eq!(
        calls[0].settings,
        CallSettings {
            model,
            reasoning_effort: None,
        }
    );
    assert!(!calls[0].has_tools);
    assert!(calls[0].prompt_text.contains("cargo test"));
}

#[tokio::test]
async fn garbage_reply_and_unexpected_eof_escalate() {
    let model = model_id("openai/gpt-6-luna");
    let provider = FakeProvider::with_events(vec![
        vec![
            ProviderEvent::TextDelta("definitely safe, go ahead!".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
        vec![ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into())],
    ]);
    let resolver = FakeResolver::ok(model, provider);
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());

    let (session1, ids1) = reviewing_session(&["ls"]);
    reviews.sync_with_permissions(&session1, None, &resolver);
    let (_, _, ruling1) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("garbage reply should complete");
    assert_eq!(
        ruling1,
        Ruling::Escalate(ReviewReason::parse("unreadable ruling").unwrap())
    );

    let (session2, ids2) = reviewing_session(&["pwd"]);
    reviews.sync_with_permissions(&session2, None, &resolver);
    let (got_id2, _, ruling2) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("unexpected EOF should escalate");
    assert_eq!(got_id2, ids2[0]);
    assert!(matches!(ruling2, Ruling::Escalate(_)));
    assert_ne!(ids1[0], ids2[0]);
}

#[tokio::test]
async fn provider_error_resolver_failure_and_missing_decision_model_escalate() {
    let model = model_id("openai/gpt-6-luna");
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());

    // 1. ProviderEvent::Error
    let err_provider =
        FakeProvider::with_events(vec![vec![ProviderEvent::Error(ProviderError::Api {
            message: "rate limited".into(),
            status_code: Some(429),
            error_code: None,
            refusal: None,
        })]]);
    let resolver1 = FakeResolver::ok(model.clone(), err_provider);
    let (session1, ids1) = reviewing_session(&["ls"]);
    reviews.sync_with_permissions(&session1, None, &resolver1);
    let (got_id1, _, ruling1) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("provider error should escalate");
    assert_eq!(got_id1, ids1[0]);
    match ruling1 {
        Ruling::Escalate(reason) => assert!(reason.as_str().contains("rate limited")),
        other => panic!("expected Escalate, got {other:?}"),
    }

    // 2. Resolver failure
    let resolver2 = FakeResolver::err(model, "missing openrouter credentials");
    let (session2, ids2) = reviewing_session(&["ls"]);
    reviews.sync_with_permissions(&session2, None, &resolver2);
    let (got_id2, _, ruling2) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("resolver failure should escalate");
    assert_eq!(got_id2, ids2[0]);
    match ruling2 {
        Ruling::Escalate(reason) => {
            assert!(reason.as_str().contains("missing openrouter credentials"))
        }
        other => panic!("expected Escalate, got {other:?}"),
    }

    // 3. Unconfigured decision_model
    let resolver3 = FakeResolver::unconfigured();
    let (session3, ids3) = reviewing_session(&["ls"]);
    reviews.sync_with_permissions(&session3, None, &resolver3);
    let (got_id3, _, ruling3) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("missing decision_model should escalate");
    assert_eq!(got_id3, ids3[0]);
    match ruling3 {
        Ruling::Escalate(reason) => assert!(reason.as_str().contains("decision_model")),
        other => panic!("expected Escalate, got {other:?}"),
    }
}

#[tokio::test]
async fn timeout_starts_after_provider_resolution_and_escalates() {
    let model = model_id("openai/gpt-6-luna");
    let resolve_delay = Duration::from_millis(80);
    let review_timeout = Duration::from_millis(50);

    let provider = Arc::new(FakeProvider::with_actions(vec![
        ProviderAction::DelayedEvents {
            delay: Duration::from_millis(15),
            events: vec![
                ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
        },
        ProviderAction::PendForever,
    ]));
    let resolver = FakeResolver {
        model: Some(model),
        resolve_fn: Box::new({
            let provider = Arc::clone(&provider);
            move |_| {
                let provider = Arc::clone(&provider);
                Box::pin(async move {
                    tokio::time::sleep(resolve_delay).await;
                    Ok(provider)
                })
            }
        }),
    };

    let mut reviews = Reviews::with_timeout(PathBuf::new(), ClientEnv::default(), review_timeout);

    // Case 1: 80ms provider resolution (> 50ms timeout) + 15ms stream (< 50ms timeout) => Approve!
    let (session1, ids1) = reviewing_session(&["cargo test"]);
    reviews.sync_with_permissions(&session1, None, &resolver);
    let (got_id1, _, ruling1) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("review should complete");
    assert_eq!(got_id1, ids1[0]);
    assert_eq!(ruling1, Ruling::Approve);

    // Case 2: 80ms provider resolution + hanging stream => does not fire before 80ms + 30ms, then escalates.
    let (session2, ids2) = reviewing_session(&["sleep 999"]);
    reviews.sync_with_permissions(&session2, None, &resolver);

    let before_deadline = tokio::select! {
        biased;
        res = reviews.next() => Some(res),
        _ = tokio::time::sleep(resolve_delay + Duration::from_millis(20)) => None,
    };
    assert!(
        before_deadline.is_none(),
        "timeout must not fire before provider resolution finishes"
    );

    let (got_id2, _, ruling2) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("timed-out review should escalate");
    assert_eq!(got_id2, ids2[0]);
    match ruling2 {
        Ruling::Escalate(reason) => assert!(reason.as_str().contains("timed out")),
        other => panic!("expected timeout Escalate, got {other:?}"),
    }
}

#[tokio::test]
async fn next_pends_when_empty_and_after_aborts_drain() {
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());
    assert!(reviews.is_empty());

    let completed = tokio::select! {
        biased;
        _ = reviews.next() => true,
        _ = tokio::time::sleep(Duration::from_millis(20)) => false,
    };
    assert!(!completed, "next() must pend when no reviews are active");

    // Start a task, abort it via sync, and verify next() drains the cancellation and still pends.
    let (entered_tx, entered_rx) = oneshot::channel();
    let (drop_tx, drop_rx) = oneshot::channel();
    let provider = FakeProvider::with_actions(vec![ProviderAction::StallUntilDrop {
        entered: entered_tx,
        dropped: Arc::new(Mutex::new(Some(drop_tx))),
    }]);
    let resolver = FakeResolver::ok(model_id("openai/gpt-6-luna"), provider);
    let (mut session, ids) = reviewing_session(&["cargo test"]);
    reviews.sync_with_permissions(&session, None, &resolver);
    tokio::time::timeout(TEST_TIMEOUT, entered_rx)
        .await
        .expect("task entered")
        .expect("entered");

    apply_decider(&mut session, |s| {
        s.approve_provider_tool(ids[0], miso_core::types::Approver::Auto)
    })
    .expect("approve_provider_tool");
    reviews.sync_with_permissions(&session, None, &resolver);
    assert!(reviews.is_empty());
    tokio::time::timeout(TEST_TIMEOUT, drop_rx)
        .await
        .expect("aborted")
        .expect("dropped");

    let completed_after_abort = tokio::select! {
        biased;
        _ = reviews.next() => true,
        _ = tokio::time::sleep(Duration::from_millis(20)) => false,
    };
    assert!(
        !completed_after_abort,
        "next() must ignore cancelled tasks and pend when empty"
    );
}

#[tokio::test]
async fn panicking_task_escalates_cleanly() {
    let model = model_id("openai/gpt-6-luna");
    let provider = FakeProvider::with_actions(vec![ProviderAction::Panic("boom")]);
    let resolver = FakeResolver::ok(model, provider);
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());

    let (session, ids) = reviewing_session(&["ls"]);
    let id = ids[0];
    reviews.sync_with_permissions(&session, None, &resolver);
    let ticket = reviews.ticket(id).expect("ticket");

    let (got_id, got_ticket, ruling) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("panicking task should escalate cleanly");
    assert_eq!(got_id, id);
    assert_eq!(got_ticket, ticket);
    assert!(matches!(ruling, Ruling::Escalate(_)));
    assert!(reviews.is_empty());
}

#[tokio::test]
async fn sync_ignores_non_reviewing_calls_and_runs_reviewing_calls_concurrently() {
    let model = model_id("openai/gpt-6-luna");
    let provider = FakeProvider::with_actions(vec![
        ProviderAction::DelayedEvents {
            delay: Duration::from_secs(60),
            events: vec![
                ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ],
        },
        ProviderAction::Events(vec![
            ProviderEvent::TextDelta(r#"{"ruling":"deny","reason":"bad"}"#.into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]),
    ]);
    let resolver = FakeResolver::ok(model, provider.clone());
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());

    // Build 4 gated calls: [0]=Manual, [1]=Reviewing(slow), [2]=Escalated, [3]=Reviewing(fast).
    let now = Utc::now();
    let tools: Vec<ToolItem> = ["manual", "slow", "escalated", "fast"]
        .into_iter()
        .map(|cmd| {
            ToolItem::fixture_gated(
                "shell",
                json!({ "command": cmd }).to_string(),
                ToolItemStatus::AwaitingApproval,
                json!({ "command": cmd }),
                shell_approval(cmd),
            )
        })
        .collect();
    let ids: Vec<ItemId> = tools.iter().map(ToolItem::id).collect();
    let mut session = Session::with_turns_for_test(vec![
        Turn::User(UserTurn::for_test(
            Uuid::new_v4(),
            now,
            &["Run tests"],
            UserTurnStatus::Done,
        )),
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            now,
            tools.into_iter().map(Item::Tool).collect(),
        )),
    ]);
    apply_decider(&mut session, |s| s.begin_review(ids[1])).unwrap();
    apply_decider(&mut session, |s| s.begin_review(ids[2])).unwrap();
    apply_decider(&mut session, |s| {
        s.escalate_review(ids[2], ReviewReason::parse("already escalated").unwrap())
    })
    .unwrap();
    apply_decider(&mut session, |s| s.begin_review(ids[3])).unwrap();

    reviews.sync_with_permissions(&session, None, &resolver);
    assert!(reviews.ticket(ids[0]).is_none());
    assert!(reviews.ticket(ids[1]).is_some());
    assert!(reviews.ticket(ids[2]).is_none());
    assert!(reviews.ticket(ids[3]).is_some());

    let (first_done, _, ruling) = tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("fast second review should complete without waiting for slow first");
    assert_eq!(first_done, ids[3]);
    assert_eq!(ruling, Ruling::Deny(ReviewReason::parse("bad").unwrap()));
    assert!(!reviews.is_empty());
    assert_eq!(provider.calls().len(), 2);
}

mod decisions;
mod pauses;

#[tokio::test]
async fn a_review_call_is_a_review_in_the_sessions_workspace_and_environment() {
    let provider = FakeProvider::with_events(vec![vec![
        ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]]);
    let resolver = FakeResolver::ok(model_id("openai/gpt-6-luna"), provider.clone());
    let env = ClientEnv::from_vars([("MISO_SCOPE_TEST", "set")]);
    let root = std::path::PathBuf::from("/work/repo");
    let mut reviews = Reviews::new(root.clone(), env.clone());
    let (session, _) = reviewing_session(&["cargo test"]);

    reviews.sync_with_permissions(&session, None, &resolver);
    tokio::time::timeout(TEST_TIMEOUT, reviews.next())
        .await
        .expect("review should complete");

    assert_eq!(
        provider.calls()[0].scope,
        CallScope {
            session_id: session.id(),
            workspace_root: root,
            env,
            purpose: CallPurpose::Review,
        }
    );
}

#[tokio::test]
async fn stopping_reviews_drops_their_streams_before_it_returns() {
    let (entered_tx, entered_rx) = oneshot::channel();
    let (drop_tx, mut drop_rx) = oneshot::channel();
    let provider = FakeProvider::with_actions(vec![ProviderAction::StallUntilDrop {
        entered: entered_tx,
        dropped: Arc::new(Mutex::new(Some(drop_tx))),
    }]);
    let resolver = FakeResolver::ok(model_id("openai/gpt-6-luna"), provider);
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());
    let (session, _) = reviewing_session(&["cargo test"]);
    reviews.sync_with_permissions(&session, None, &resolver);
    tokio::time::timeout(TEST_TIMEOUT, entered_rx)
        .await
        .expect("task entered")
        .expect("entered");

    reviews.stop().await;

    assert!(drop_rx.try_recv().is_ok(), "the stream was still open");
    assert!(reviews.is_empty());
}
