use super::assistant_turns;
use super::harness::HoldTool;
use super::harness::follower::Follower;
use super::*;
use crate::agent::config_owner::ConfigOwner;
use crate::agent::live_session::attach::FeedHandle;
use crate::agent::live_session::{FlushHandle, StartupSessionMode};
use crate::agent::protocol::{Decision, Reply};
use crate::agent::shell_permissions::{PermissionRule, ShellPermissions};
use crate::agent::types::{GateReview, ReviewReason, ToolItemStatus};
use crate::agent::workspace_scope::WorkspaceScope;
use crate::config::{Config, ConfigState, ModelId, SavedDefaults, SettingKey};
use crate::daemon::host::{Host, HostInputs};
use crate::project::{ClientEnv, Project, UserPaths};
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::ActiveProvider;
use crate::provider::openai::OpenAiProvider;
use crate::provider::types::{ProviderEvent, StopReason};
use crate::session_store::SessionStore;
use crate::tool::{ApprovalRequest, ShellApproval, Tool};
use futures::stream;
use serde_json::json;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

const TEST_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) async fn within<F: std::future::Future>(label: &str, fut: F) -> F::Output {
    tokio::time::timeout(TEST_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
}

pub(super) fn model_id(raw: &str) -> ModelId {
    raw.parse().expect("valid test model id")
}

pub(super) fn gated_shell_request(command: &str) -> ApprovalRequest {
    ApprovalRequest {
        title: "Run shell command".into(),
        details: json!({
            "command": command,
            "shell": "/bin/sh",
            "workspace_root": "/tmp",
            "timeout_ms": 30_000,
        }),
        shell: Some(ShellApproval {
            command: command.into(),
            offer: vec![PermissionRule::try_from(command.to_owned()).unwrap()],
        }),
    }
}

pub(super) fn ruling_action(json: &str) -> DecisionAction {
    DecisionAction::Events(vec![
        ProviderEvent::TextDelta(json.to_owned()),
        done_event(),
    ])
}

pub(super) fn channel_decision() -> (
    Arc<ScriptedCallProvider>,
    mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Arc::new(ScriptedCallProvider::scripted(vec![
            DecisionAction::Channel(tx),
        ])),
        rx,
    )
}

pub(super) fn stall_decision() -> (
    Arc<ScriptedCallProvider>,
    oneshot::Receiver<()>,
    oneshot::Receiver<()>,
) {
    let (entered_tx, entered_rx) = oneshot::channel();
    let (drop_tx, drop_rx) = oneshot::channel();
    let provider = Arc::new(ScriptedCallProvider::scripted(vec![
        DecisionAction::StallUntilDrop {
            entered: entered_tx,
            dropped: Arc::new(Mutex::new(Some(drop_tx))),
        },
    ]));
    (provider, entered_rx, drop_rx)
}

#[inline]
pub(super) fn done_event() -> ProviderEvent {
    ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }
}

pub(super) fn send_done(call: &mpsc::UnboundedSender<ProviderEvent>) {
    call.send(done_event()).unwrap();
}

pub(super) enum DecisionAction {
    Events(Vec<ProviderEvent>),
    StallUntilDrop {
        entered: oneshot::Sender<()>,
        dropped: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    },
    Channel(mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>),
}

struct DropSignal(Option<oneshot::Sender<()>>);
impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

/// Test provider usable as both the main provider and scripted decision-model provider, recording
/// every `PromptProjection` it receives.
#[derive(Clone)]
pub(super) struct ScriptedCallProvider {
    actions: Arc<Mutex<VecDeque<DecisionAction>>>,
    projections: Arc<Mutex<Vec<crate::agent::projection::PromptProjection>>>,
    main_calls: Option<mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>>,
}

impl ScriptedCallProvider {
    pub(super) fn channel(tx: mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>) -> Self {
        Self {
            actions: Arc::default(),
            projections: Arc::default(),
            main_calls: Some(tx),
        }
    }

    pub(super) fn scripted(actions: Vec<DecisionAction>) -> Self {
        Self {
            actions: Arc::new(Mutex::new(actions.into())),
            projections: Arc::default(),
            main_calls: None,
        }
    }

    pub(super) fn projections(&self) -> Vec<crate::agent::projection::PromptProjection> {
        self.projections.lock().unwrap().clone()
    }
}

fn unfold_channel(
    tx: &mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>,
) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let _ = tx.send(ev_tx);
    Box::pin(stream::unfold(ev_rx, |mut rx| async move {
        rx.recv().await.map(|ev| (ev, rx))
    }))
}

impl Provider for ScriptedCallProvider {
    async fn stream(
        &self,
        _: Uuid,
        projection: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.projections.lock().unwrap().push(projection.clone());
        if let Some(tx) = &self.main_calls {
            return unfold_channel(tx);
        }
        let action = self
            .actions
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected decision-model call");
        match action {
            DecisionAction::Events(events) => Box::pin(stream::iter(events)),
            DecisionAction::StallUntilDrop { entered, dropped } => {
                let _ = entered.send(());
                let guard = DropSignal(dropped.lock().unwrap().take());
                Box::pin(stream::unfold(guard, |guard| async move {
                    std::future::pending::<()>().await;
                    drop(guard);
                    None
                }))
            }
            DecisionAction::Channel(tx) => unfold_channel(&tx),
        }
    }
}

pub(super) struct AutoFixture {
    _dir: tempfile::TempDir,
    store: SessionStore,
    pub(super) view: Follower,
    pub(super) feed: FeedHandle,
    flush: FlushHandle,
    pub(super) commands: mpsc::UnboundedSender<Command>,
    run: JoinHandle<Result<Session, AgentError>>,
    pub(super) config_owner: ConfigOwner,
    pub(super) auto_handle: AutoApproval<ScriptedCallProvider>,
    pub(super) main_provider: ScriptedCallProvider,
    pub(super) main_calls: mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
    seats_tx: Option<watch::Sender<usize>>,
}

pub(super) struct FixtureOptions {
    pub(super) initial_auto: bool,
    pub(super) saved_auto: bool,
    pub(super) decision_model: Option<ModelId>,
    pub(super) has_credentials: bool,
    pub(super) with_rules: bool,
    pub(super) initial_seats: Option<usize>,
}

impl Default for FixtureOptions {
    fn default() -> Self {
        Self {
            initial_auto: true,
            saved_auto: true,
            decision_model: Some(model_id("openai/gpt-6-luna")),
            has_credentials: true,
            with_rules: false,
            initial_seats: None,
        }
    }
}

impl AutoFixture {
    pub(super) fn start(
        opts: FixtureOptions,
        decision_provider: Arc<ScriptedCallProvider>,
        tools: Vec<Arc<dyn Tool>>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let mut live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let feed = live.feed_handle();
        let view = Follower::attach(feed.clone());
        let mut config_state =
            ConfigState::for_test(Default::default(), &dir.path().join("miso.toml"));
        config_state.saved = Arc::new(SavedDefaults {
            auto_approval: opts.saved_auto,
            decision_model: opts.decision_model,
            ..(*config_state.saved).clone()
        });
        let config_owner = ConfigOwner::new(config_state.clone());
        let config_follow = config_owner.follow();
        live.change(|draft| {
            draft.emit(LiveChange::Config(Arc::new(config_state)));
            if opts.initial_auto {
                draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
            }
        });
        let flush = live.flush_handle();
        let has_creds = opts.has_credentials;
        let (auto_handle, toggle_tx) = AutoApproval::new(
            None,
            Some(config_owner.clone()),
            move |_| {
                let provider = Arc::clone(&decision_provider);
                Box::pin(async move { Ok(provider) })
            },
            move |_| has_creds,
        );
        let rules = if opts.with_rules {
            let (reader, writer) = ShellPermissions::new(
                crate::agent::shell_permissions::ShellRules::default(),
                live.session().shell_rules().clone(),
                WorkspaceScope::new(dir.path().to_path_buf()),
            );
            LoopRules::Root { reader, writer }
        } else {
            LoopRules::None
        };
        let (main_tx, main_calls) = mpsc::unbounded_channel();
        let main_provider = ScriptedCallProvider::channel(main_tx);
        let mut registry = ToolRegistry::default();
        registry.register_all(tools).unwrap();
        let (commands, cmd_rx) = mpsc::unbounded_channel();

        let (close, seats_tx) = match opts.initial_seats {
            Some(seats) => {
                let (seats_tx, seats_rx) = watch::channel(seats);
                (
                    Some(RootClose::new(seats_rx, Box::new(|| true))),
                    Some(seats_tx),
                )
            }
            None => (None, None),
        };

        let wiring = LoopWiring {
            config: Some(config_follow),
            rules,
            auto_approval: Some(auto_handle.clone()),
            auto_approval_toggle: Some(toggle_tx),
            close,
            ..LoopWiring::default()
        };
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            wiring,
            ..LoopConfig::new(cmd_rx, main_provider.clone(), live, Arc::new(registry))
        }));
        Self {
            _dir: dir,
            store,
            view,
            feed,
            flush,
            commands,
            run,
            config_owner,
            auto_handle,
            main_provider,
            main_calls,
            seats_tx,
        }
    }

    pub(super) fn request(&mut self, action: Action) -> oneshot::Receiver<Reply> {
        let session_id = self.view.session().id();
        let (reply, rx) = crate::agent::protocol::ReplySender::channel();
        self.commands
            .send(Command::Request {
                request_id: Uuid::new_v4(),
                session_id,
                reply,
                action,
            })
            .unwrap();
        rx
    }

    pub(super) fn send(&mut self, action: Action) {
        drop(self.request(action));
    }

    pub(super) async fn session_until(&mut self, pred: impl FnMut(&Session) -> bool) -> Session {
        self.view.session_until_within(TEST_TIMEOUT, pred).await
    }

    pub(super) async fn next_main_call(&mut self) -> mpsc::UnboundedSender<ProviderEvent> {
        within("main provider call", self.main_calls.recv())
            .await
            .expect("main provider channel open")
    }

    pub(super) async fn submit_shell(
        &mut self,
        prompt: &str,
        item_id: &str,
        command: &str,
        finish: bool,
    ) -> mpsc::UnboundedSender<ProviderEvent> {
        self.send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: prompt.into(),
        });
        let call = self.next_main_call().await;
        call.send(ProviderEvent::ToolCallStarted {
            item_id: item_id.into(),
            call_id: format!("call_{item_id}"),
            name: "shell".into(),
        })
        .unwrap();
        call.send(ProviderEvent::ToolCallArgumentsDone {
            item_id: item_id.into(),
            arguments: json!({ "command": command }).to_string(),
        })
        .unwrap();
        if finish {
            send_done(&call);
        }
        call
    }

    pub(super) async fn record(&self, id: Uuid) -> Session {
        within("flush", self.flush.flush()).await.unwrap();
        self.store.read(id).expect("stored session").session
    }

    pub(super) async fn assert_logged_contains(&self, id: Uuid, fragment: &str) -> Session {
        let recorded = self.record(id).await;
        let serialized = serde_json::to_string(provider_tool(&recorded, "shell").unwrap()).unwrap();
        assert!(
            serialized.contains(fragment),
            "expected {fragment} in log: {serialized}"
        );
        recorded
    }

    pub(super) async fn finish_and_assert_log(&mut self, fragment: &str) -> Session {
        let cont = self.next_main_call().await;
        send_done(&cont);
        let done = self
            .session_until(|s| {
                provider_tool(s, "shell").is_some_and(|t| t.status() == ToolItemStatus::Completed)
            })
            .await;
        self.assert_logged_contains(done.id(), fragment).await
    }

    pub(super) async fn clear_and_wait(&mut self) -> Session {
        let old_id = self.view.session().id();
        self.send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        });
        self.session_until(|s| s.id() != old_id).await
    }

    pub(super) async fn shutdown(self) -> Session {
        let _ = self.commands.send(Command::Shutdown);
        within("loop shutdown", self.run)
            .await
            .expect("loop did not panic")
            .expect("loop exited cleanly")
    }
}

#[tokio::test]
async fn model_approves_runs_call_records_approver_model_and_never_publishes_prompt() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo test")));
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(
        r#"{"ruling":"approve"}"#,
    )]));
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold.clone() as Arc<dyn Tool>],
    );

    let mut observer = fx.feed.attach(None).await.unwrap();
    let saw_prompt = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_prompt_flag = Arc::clone(&saw_prompt);
    let watch_task = tokio::spawn(async move {
        let crate::agent::live_session::attach::Start::Snapshot { seq, ref session } =
            observer.start
        else {
            return;
        };
        let mut replica = crate::agent::replica::Replica::new(seq, (**session).clone());
        while let Ok(Some(update)) = observer.recv().await {
            let _ = replica.apply(&update);
            let mut ended = false;
            while let Some(step) =
                futures::FutureExt::now_or_never(tokio::task::coop::unconstrained(observer.recv()))
            {
                match step {
                    Ok(Some(next)) => {
                        let _ = replica.apply(&next);
                    }
                    _ => {
                        ended = true;
                        break;
                    }
                }
            }
            if !replica.session().awaiting_approvals().is_empty() {
                saw_prompt_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if ended {
                break;
            }
        }
    });

    fx.submit_shell("run tests", "fc1", "cargo test", true)
        .await;
    within("approved call entered tool", hold.entered.notified()).await;
    hold.release.notify_one();

    fx.finish_and_assert_log("\"Model\"").await;
    assert!(!saw_prompt.load(std::sync::atomic::Ordering::SeqCst));

    drop(fx.shutdown().await);
    let _ = tokio::time::timeout(TEST_TIMEOUT, watch_task).await;
}

#[tokio::test]
async fn model_denies_settles_denied_and_model_reads_denial_reason() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("rm -rf data")));
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(
        r#"{"ruling":"deny","reason":"deletes user files"}"#,
    )]));
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold.clone() as Arc<dyn Tool>],
    );

    fx.submit_shell("clean up", "fc1", "rm -rf data", true)
        .await;
    let cont = fx.next_main_call().await;
    send_done(&cont);

    let denied = fx
        .session_until(|s| {
            provider_tool(s, "shell").is_some_and(|t| t.status() == ToolItemStatus::Denied)
        })
        .await;
    assert_eq!(hold.executions(), 1);
    let recorded = fx.record(denied.id()).await;
    let tool = provider_tool(&recorded, "shell").unwrap();
    assert_eq!(tool.status(), ToolItemStatus::Denied);
    assert_eq!(
        tool.output(),
        Some("denied by decision model: deletes user files")
    );

    let projections = fx.main_provider.projections();
    let cont_prompt = format!("{:?}", projections.last().unwrap().turns());
    assert!(
        cont_prompt.contains("denied by decision model: deletes user files"),
        "continuation prompt missing denial text: {cont_prompt}"
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn model_escalates_and_garbage_reply_surface_in_awaiting_approvals() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("git push")));
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![
        ruling_action(r#"{"ruling":"escalate","reason":"needs confirmation"}"#),
        ruling_action("not valid json"),
    ]));
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold.clone() as Arc<dyn Tool>],
    );

    fx.submit_shell("push branch", "fc1", "git push", true)
        .await;
    let escalated = fx
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    let tool1 = escalated.awaiting_approvals()[0];
    assert_eq!(
        tool1.review(),
        Some(&GateReview::Escalated(
            ReviewReason::parse("needs confirmation").unwrap()
        ))
    );
    let tool1_id = tool1.id();

    fx.send(Action::ToolApproval {
        tool_item_id: tool1_id,
        decision: Decision::Approve { note: None },
    });
    within("manual approval entered tool", hold.entered.notified()).await;
    hold.release.notify_one();
    let cont1 = fx.next_main_call().await;
    send_done(&cont1);
    fx.session_until(|s| !s.has_active_assistant_turn()).await;

    fx.submit_shell("second", "fc2", "git push", true).await;
    let garbage_escalated = fx
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    assert_eq!(
        garbage_escalated.awaiting_approvals()[0].review(),
        Some(&GateReview::Escalated(
            ReviewReason::parse("unreadable ruling").unwrap()
        ))
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn user_approves_reviewing_call_runs_manual_and_late_ruling_drops_without_rejection() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo check")));
    let (decision_provider, mut rev_calls) = channel_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold.clone() as Arc<dyn Tool>],
    );

    fx.submit_shell("check", "fc1", "cargo check", true).await;
    let review_stream = within("review call", rev_calls.recv()).await.unwrap();
    let reviewing = fx
        .session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;
    assert!(reviewing.awaiting_approvals().is_empty());
    let shell_id = provider_tool(&reviewing, "shell").unwrap().id();

    let reply = fx.request(Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    let reply = within("approval reply", reply).await.unwrap();
    assert!(matches!(reply, Reply::Accepted { .. }));

    let _ = review_stream.send(ProviderEvent::TextDelta(
        r#"{"ruling":"deny","reason":"late"}"#.into(),
    ));
    let _ = review_stream.send(done_event());

    within("entered tool", hold.entered.notified()).await;
    hold.release.notify_one();
    let recorded = fx.finish_and_assert_log("\"Manual\"").await;
    assert!(recorded.live().error().is_none());
    fx.shutdown().await;
}

#[tokio::test]
async fn stale_ticket_after_rereview_is_dropped_and_current_ticket_applies() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let mut live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    live.change(|draft| {
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
        crate::agent::live_session::add_turn(draft, "hi");
        assistant_turns::start(draft).unwrap();
        let id = draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc1", "call1", "shell", r#"{"command":"ls"}"#)
            })
            .unwrap();
        let gate = crate::tool::GateRequest {
            approval: Some(gated_shell_request("ls")),
            ..crate::tool::GateRequest::new(json!({"command": "ls"}))
        };
        draft
            .apply_decider(|s| s.prepare_provider_tool(id, gate))
            .unwrap();
        draft.apply_certain_decider(|s| s.await_tool_response());
        draft.apply_decider(|s| s.begin_review(id)).unwrap();
    });
    let item_id = provider_tool(live.session(), "shell").unwrap().id();
    let reviewing_snapshot = live.session().clone();
    let (decision_provider, _rev_rx) = channel_decision();
    let (auto, toggle_tx) = AutoApproval::new(
        Some(model_id("openai/gpt-6-luna")),
        None,
        move |_| {
            let p = Arc::clone(&decision_provider);
            Box::pin(async move { Ok(p) })
        },
        |_| true,
    );
    toggle_tx.send_replace(true);

    let mut reviews = crate::agent::auto_approval::Reviews::new();
    reviews.sync(live.session(), &auto);
    let old_ticket = reviews.ticket(item_id).unwrap();

    live.change(|draft| {
        draft
            .apply_decider(|s| s.escalate_review(item_id, ReviewReason::parse("reset").unwrap()))
            .unwrap();
    });
    reviews.sync(live.session(), &auto);
    live.replace_session_for_test(&reviewing_snapshot);
    reviews.sync(live.session(), &auto);
    let new_ticket = reviews.ticket(item_id).unwrap();
    assert_ne!(old_ticket, new_ticket);

    assert!(
        review_outcomes::apply(
            &mut live,
            &LoopRules::None,
            Some(&auto),
            &reviews,
            item_id,
            old_ticket,
            crate::agent::auto_approval::Ruling::Deny(ReviewReason::parse("stale").unwrap()),
        )
        .is_none()
    );
    assert!(
        provider_tool(live.session(), "shell")
            .unwrap()
            .is_reviewing()
    );
    assert!(
        review_outcomes::apply(
            &mut live,
            &LoopRules::None,
            Some(&auto),
            &reviews,
            item_id,
            new_ticket,
            crate::agent::auto_approval::Ruling::Approve,
        )
        .is_some()
    );
    assert_eq!(
        provider_tool(live.session(), "shell").unwrap().status(),
        ToolItemStatus::Approved
    );
}

#[tokio::test]
async fn ruling_not_started_or_applied_mid_stream_until_response_completes() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("ls")));
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(
        r#"{"ruling":"approve"}"#,
    )]));
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        Arc::clone(&decision_provider),
        vec![hold.clone() as Arc<dyn Tool>],
    );

    let call = fx.submit_shell("list", "fc1", "ls", false).await;
    let mid_stream = fx
        .session_until(|s| {
            provider_tool(s, "shell")
                .is_some_and(|t| t.status() == ToolItemStatus::AwaitingApproval)
        })
        .await;
    assert!(!provider_tool(&mid_stream, "shell").unwrap().is_reviewing());
    assert!(decision_provider.projections().is_empty());

    send_done(&call);
    within("approved after done", hold.entered.notified()).await;
    hold.release.notify_one();
    assert_eq!(decision_provider.projections().len(), 1);
    fx.shutdown().await;
}

#[tokio::test]
async fn session_rule_added_during_review_clears_reviewing_call_as_auto() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo build")));
    let (decision_provider, mut rev_calls) = channel_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions {
            with_rules: true,
            ..FixtureOptions::default()
        },
        decision_provider,
        vec![hold.clone() as Arc<dyn Tool>],
    );

    fx.submit_shell("build", "fc1", "cargo build", true).await;
    let _review_stream = within("review call", rev_calls.recv()).await.unwrap();
    fx.session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;

    fx.send(Action::AddSessionShellRules(vec![
        PermissionRule::try_from("cargo build".to_owned()).unwrap(),
    ]));

    within("rule cleared Reviewing call", hold.entered.notified()).await;
    hold.release.notify_one();
    fx.finish_and_assert_log("\"Auto\"").await;
    fx.shutdown().await;
}

#[tokio::test]
async fn interrupt_cancel_during_review_settles_cancelled_and_aborts_review() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo test")));
    let (decision_provider, entered_rx, drop_rx) = stall_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold as Arc<dyn Tool>],
    );

    fx.submit_shell("run", "fc1", "cargo test", true).await;
    within("review entered", entered_rx).await.unwrap();
    let reviewing = fx
        .session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;

    fx.send(Action::Cancel {
        turn_id: reviewing.current_turn_id(),
    });

    within("review aborted on Cancel", drop_rx).await.unwrap();
    let cancelled = fx
        .session_until(|s| {
            provider_tool(s, "shell").is_some_and(|t| t.status() == ToolItemStatus::Cancelled)
        })
        .await;
    fx.assert_logged_contains(cancelled.id(), "\"Unanswered\"")
        .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn daemon_root_stays_open_while_reviewing_and_closes_when_escalated() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("git push")));
    let (decision_provider, mut rev_calls) = channel_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions {
            initial_seats: Some(1),
            ..FixtureOptions::default()
        },
        decision_provider,
        vec![hold as Arc<dyn Tool>],
    );

    fx.submit_shell("push", "fc1", "git push", true).await;
    let review_stream = within("review call", rev_calls.recv()).await.unwrap();
    let reviewing = fx
        .session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;
    assert!(reviewing.is_executing());

    fx.seats_tx.as_ref().unwrap().send_replace(0);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !fx.run.is_finished(),
        "root closed while call was Reviewing"
    );

    review_stream
        .send(ProviderEvent::TextDelta(
            r#"{"ruling":"escalate","reason":"ask human"}"#.into(),
        ))
        .unwrap();
    send_done(&review_stream);

    let final_session = within("daemon root closed once escalated", fx.run)
        .await
        .unwrap()
        .unwrap();
    assert!(!final_session.is_executing());
    assert_eq!(
        provider_tool(&final_session, "shell").unwrap().status(),
        ToolItemStatus::Cancelled
    );
}

#[tokio::test]
async fn clear_reseeds_auto_approval_from_live_saved_defaults() {
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![]));
    let mut fx = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            ..FixtureOptions::default()
        },
        decision_provider,
        vec![],
    );
    assert!(!fx.view.session().auto_approval());
    assert!(!fx.auto_handle.is_enabled());

    let next_saved = SavedDefaults {
        auto_approval: true,
        ..(*fx.config_owner.follow().current().saved).clone()
    };
    fx.config_owner
        .save(SettingKey::AutoApproval, || Ok(next_saved));
    fx.session_until(|s| s.live().config().is_some_and(|c| c.saved.auto_approval))
        .await;

    let cleared = fx.clear_and_wait().await;
    assert!(cleared.auto_approval());
    assert!(fx.auto_handle.is_enabled());

    let mut disabled_saved = (*fx.config_owner.follow().current().saved).clone();
    disabled_saved.decision_model = None;
    fx.config_owner
        .save(SettingKey::DecisionModel, || Ok(disabled_saved));
    fx.session_until(|s| {
        s.live()
            .config()
            .is_some_and(|c| c.saved.decision_model.is_none())
    })
    .await;

    let cleared_again = fx.clear_and_wait().await;
    assert!(!cleared_again.auto_approval());
    assert!(!fx.auto_handle.is_enabled());
    fx.shutdown().await;
}

#[tokio::test]
async fn clearing_decision_model_via_config_save_disables_auto_approval_and_escalates_reviewing() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo test")));
    let (decision_provider, entered_rx, drop_rx) = stall_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold as Arc<dyn Tool>],
    );

    fx.submit_shell("run", "fc1", "cargo test", true).await;
    within("review entered", entered_rx).await.unwrap();
    fx.session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;

    let mut next_saved = (*fx.config_owner.follow().current().saved).clone();
    next_saved.decision_model = None;
    fx.config_owner
        .save(SettingKey::DecisionModel, || Ok(next_saved));

    let escalated = fx
        .session_until(|s| !s.auto_approval() && !s.awaiting_approvals().is_empty())
        .await;
    assert!(!fx.auto_handle.is_enabled());
    assert_eq!(
        escalated.awaiting_approvals()[0].review(),
        Some(&GateReview::Escalated(
            ReviewReason::parse("decision_model cleared").unwrap()
        ))
    );
    within("review aborted on decision_model clear", drop_rx)
        .await
        .unwrap();
    fx.shutdown().await;
}

#[test]
fn host_start_root_initializes_auto_approval_and_writes_no_log_for_empty_session() {
    let tmp = tempfile::tempdir().unwrap();
    let auth_path = tmp.path().join("auth.json");
    crate::auth::store_openrouter_api_key(&auth_path, "sk-or-test".into()).unwrap();
    let launch = tmp.path().join("ws");
    std::fs::create_dir_all(&launch).unwrap();
    let launch = launch.canonicalize().unwrap();
    let config_path = tmp.path().join("miso.toml");
    let state_dir = tmp.path().join("state");
    let provider = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key(crate::auth::SecretValue::from("sk-test")).unwrap(),
    ));
    let start_with = |auth: PathBuf, decision_model: Option<ModelId>| {
        let mut cfg_state = ConfigState::for_test(Default::default(), &config_path);
        cfg_state.saved = Arc::new(SavedDefaults {
            auto_approval: true,
            decision_model,
            ..(*cfg_state.saved).clone()
        });
        let host = Host::new(HostInputs {
            config: &Config::default(),
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: auth,
            config_state: cfg_state,
            provider: provider.clone(),
            models: crate::model_catalog::ModelCatalog::empty(),
        });
        let startup = crate::startup::resolve_startup(
            state_dir.clone(),
            &UserPaths {
                config_path: config_path.clone(),
                home: None,
            },
            ClientEnv::from_vars([("SHELL", "/bin/sh")]),
            &ToolLimits::default(),
            &launch,
            StartupSessionMode::New,
        )
        .unwrap();
        host.start_root(startup, CallSettings::default(), provider.clone())
            .unwrap()
    };

    let or_model = Some(model_id("openrouter/moonshotai/kimi-k2.5"));
    let root = start_with(auth_path, or_model.clone());
    assert!(root.live_session.session().auto_approval());
    assert!(
        !root
            .live_session
            .store()
            .log_path(root.live_session.session().id())
            .exists(),
        "empty session must not create a log"
    );
    drop(root);

    let root_no_model = start_with(tmp.path().join("empty_auth.json"), None);
    assert!(!root_no_model.live_session.session().auto_approval());
    drop(root_no_model);

    if std::env::var("OPENROUTER_API_KEY").is_err() {
        let root_missing_creds = start_with(tmp.path().join("empty_auth.json"), or_model);
        assert!(!root_missing_creds.live_session.session().auto_approval());
        let err = root_missing_creds
            .live_session
            .session()
            .live()
            .error()
            .expect("missing decision_model credentials should emit LiveChange::Error");
        assert!(matches!(&**err, AgentError::Config(msg) if msg.contains("OPENROUTER_API_KEY")));
    }
}
