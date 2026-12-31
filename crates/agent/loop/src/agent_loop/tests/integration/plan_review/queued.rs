//! Messages the user sent while the model drafted: they reach the model before a review opens.
use super::*;
use crate::agent_loop::HoldTool;
use miso_core::config::ToolLimits;
use miso_core::projection::PromptProjection;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{CallScope, ProviderEvent, StopReason};
use miso_core::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use miso_core::types::{CallSettings, Session, UserTurnStatus};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

const DEFERRED: &str = "No review was shown";

/// Hands the test each call's prompt and the channel that drives its stream.
struct Calls(mpsc::UnboundedSender<Call>);

struct Call {
    prompt: PromptProjection,
    events: mpsc::UnboundedSender<ProviderEvent>,
}

impl Provider for Calls {
    async fn stream(
        &self,
        _: &CallScope,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (events, rx) = mpsc::unbounded_channel();
        let _ = self.0.send(Call {
            prompt: prompt.clone(),
            events,
        });
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

impl Call {
    fn plan(&self, actions: &[&str]) {
        for event in plan_calls(actions) {
            self.events.send(event).unwrap();
        }
    }

    fn done(&self) {
        let stop_reason = StopReason::EndTurn;
        self.events
            .send(ProviderEvent::Done { stop_reason })
            .unwrap();
    }

    fn request_approval(&self) {
        self.plan(&[r#"{"action":"request_approval"}"#]);
        self.done();
    }

    fn sent(&self) -> String {
        format!("{:?}", self.prompt)
    }
}

/// A `read` of a File Reference that waits until the test lets it go. `@gone` then fails.
struct HeldRead {
    definition: ToolDefinition,
    release: Arc<Notify>,
}

#[async_trait::async_trait]
impl Tool for HeldRead {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let gone = arguments["path"].as_str() == Some("gone");
        context.permission(GateRequest::new(arguments)).await?;
        tokio::select! {
            () = context.cancelled() => Err(ToolError::cancelled()),
            () = self.release.notified() => match gone {
                true => Err(ToolError::failure("not_found", "no such file")),
                false => Ok("text of the file".into()),
            },
        }
    }
}

struct Drafting {
    _dir: tempfile::TempDir,
    _terminal: Arc<()>,
    commands: RootCommands,
    calls: mpsc::UnboundedReceiver<Call>,
    release: Arc<Notify>,
    shell: Arc<HoldTool>,
    handle: tokio::task::JoinHandle<Result<Session, miso_core::protocol::AgentError>>,
}

impl Drafting {
    /// A plan turn whose first call has written a draft and is still streaming.
    async fn new(terminal_attached: bool) -> (Self, Call) {
        let dir = tempfile::tempdir().unwrap();
        let (live, _) = start_runtime(store_at(dir.path()), miso_session::StartupSessionMode::New);
        let (commands, rx) = root_channel(live.session().id());
        let terminal = Arc::new(());
        if terminal_attached {
            commands
                .send_command(crate::command::Command::PlanReviews(Arc::downgrade(
                    &terminal,
                )))
                .unwrap();
        }
        let (sender, calls) = mpsc::unbounded_channel();
        let mut config = workspace_config(
            rx,
            Calls(sender),
            live,
            dir.path().to_owned(),
            ToolLimits::default(),
        );
        let release = Arc::new(Notify::new());
        let mut registry = miso_tools::ToolRegistry::default();
        registry
            .register(Arc::new(HeldRead {
                definition: ToolDefinition {
                    name: "read".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type": "object"}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                },
                release: release.clone(),
            }))
            .unwrap();
        let plan = config
            .registry
            .lookup("plan", &serde_json::json!({"action": "read"}), "plan");
        registry.register(plan.unwrap()).unwrap();
        let shell = Arc::new(HoldTool::new("shell"));
        registry.register(shell.clone()).unwrap();
        config.registry = Arc::new(registry);
        config.wiring.env = miso_core::project::ClientEnv::from_vars([("HOME", dir.path())]);
        config.prompt_modes = mode_registry();
        config.mode_id = "plan".into();
        let handle = tokio::spawn(run_agent_loop(config));
        let mut rig = Self {
            _dir: dir,
            _terminal: terminal,
            commands,
            calls,
            release,
            shell,
            handle,
        };
        rig.submit("plan this");
        let call = rig.call().await;
        call.plan(&[r#"{"action":"write","topic":"test","markdown":"first"}"#]);
        (rig, call)
    }

    /// Ends the loop while its Session Log is still on disk.
    async fn finish(self) {
        drop(self.commands);
        self.handle.await.unwrap().unwrap();
    }

    fn submit(&self, text: &str) {
        let submission_id = Uuid::new_v4();
        let text = text.into();
        self.commands
            .send(Action::SubmitComposer {
                submission_id,
                text,
            })
            .unwrap();
    }

    async fn call(&mut self) -> Call {
        tokio::time::timeout(Duration::from_secs(5), self.calls.recv())
            .await
            .expect("a provider call starts")
            .unwrap()
    }

    async fn no_call(&mut self) {
        let next = tokio::time::timeout(Duration::from_millis(100), self.calls.recv()).await;
        assert!(next.is_err(), "no call starts yet");
    }

    /// The model asks again, having answered what it was sent: the review opens.
    async fn opens_a_review(&self, call: Call) {
        assert!(attached_now().plan_review().is_none());
        call.request_approval();
        wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    }
}

fn waiting(session: &Session, text: &str, status: UserTurnStatus) -> bool {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .any(|user| user.text().contains(text) && user.status() == status)
}

#[tokio::test]
async fn queued_messages_reach_the_model_before_a_review_opens() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.submit("also cover errors");
    rig.submit("and logging");
    wait_for_snapshot(5000, |s| waiting(s, "and logging", UserTurnStatus::Ready)).await;
    call.request_approval();
    let next = rig.call().await;
    let sent = next.sent();
    for text in ["also cover errors", "and logging", DEFERRED] {
        assert!(sent.contains(text), "{text}: {sent}");
    }
    assert_eq!(attached_now().live().mode(), "plan");
    rig.opens_a_review(next).await;
    rig.finish().await;
}

/// The message and the request are both there when the loop next looks.
#[tokio::test]
async fn a_message_arriving_with_the_request_goes_first() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.submit("also cover errors");
    call.request_approval();
    let next = rig.call().await;
    assert!(next.sent().contains("also cover errors"));
    rig.opens_a_review(next).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_request_waits_for_a_message_still_loading() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.submit("follow @a");
    wait_for_snapshot(5000, |s| {
        waiting(s, "follow", UserTurnStatus::Materializing)
    })
    .await;
    call.request_approval();
    rig.no_call().await;
    assert!(attached_now().plan_review().is_none());
    rig.release.notify_one();
    let next = rig.call().await;
    let sent = next.sent();
    assert!(
        sent.contains("follow @a") && sent.contains("text of the file"),
        "{sent}"
    );
    rig.opens_a_review(next).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_rejected_message_leaves_the_model_to_ask_again() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.submit("follow @gone");
    wait_for_snapshot(5000, |s| {
        waiting(s, "follow", UserTurnStatus::Materializing)
    })
    .await;
    call.request_approval();
    rig.no_call().await;
    rig.release.notify_one();
    let next = rig.call().await;
    let sent = next.sent();
    assert!(
        sent.contains(DEFERRED) && !sent.contains("follow @gone"),
        "{sent}"
    );
    assert_eq!(attached_now().pending_restorations().len(), 1);
    rig.opens_a_review(next).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_cancel_while_the_request_waits_for_a_load_ends_the_turn() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.submit("follow @a");
    wait_for_snapshot(5000, |s| {
        waiting(s, "follow", UserTurnStatus::Materializing)
    })
    .await;
    call.request_approval();
    rig.no_call().await;
    let turn_id = attached_now().current_turn_id();
    rig.commands.send(Action::Cancel { turn_id }).unwrap();
    wait_for_snapshot(5000, |s| {
        !s.is_in_flight() && s.pending_restorations().len() == 1
    })
    .await;
    rig.no_call().await;
    rig.submit("carry on");
    let next = rig.call().await;
    assert!(next.sent().contains("carry on"));
    rig.opens_a_review(next).await;
    rig.finish().await;
}

#[tokio::test]
async fn send_now_after_the_request_sends_the_message_and_opens_no_review() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.submit("also cover errors");
    wait_for_snapshot(5000, |s| {
        waiting(s, "also cover errors", UserTurnStatus::Ready)
    })
    .await;
    call.plan(&[r#"{"action":"request_approval"}"#]);
    rig.commands.send(Action::SendQueued).unwrap();
    let next = rig.call().await;
    assert!(next.sent().contains("also cover errors"));
    rig.opens_a_review(next).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_queued_message_changes_nothing_where_no_review_can_show() {
    let (mut rig, call) = Drafting::new(false).await;
    rig.submit("also cover errors");
    call.request_approval();
    let sent = rig.call().await.sent();
    assert!(
        sent.contains("supports plan review") && !sent.contains(DEFERRED),
        "{sent}"
    );
    rig.finish().await;
}

#[tokio::test]
async fn a_message_arriving_before_the_response_ends_goes_first() {
    let (mut rig, call) = Drafting::new(true).await;
    call.plan(&[r#"{"action":"request_approval"}"#]);
    wait_for_snapshot(5000, |s| s.pending_plan_review().is_some()).await;
    rig.submit("also cover errors");
    wait_for_snapshot(5000, |s| {
        waiting(s, "also cover errors", UserTurnStatus::Ready)
    })
    .await;
    call.done();
    let next = rig.call().await;
    let sent = next.sent();
    assert!(
        sent.contains("also cover errors") && sent.contains(DEFERRED),
        "{sent}"
    );
    rig.opens_a_review(next).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_response_that_fails_after_the_request_opens_no_review() {
    let (mut rig, call) = Drafting::new(true).await;
    call.plan(&[r#"{"action":"request_approval"}"#]);
    wait_for_snapshot(5000, |s| s.pending_plan_review().is_some()).await;
    rig.submit("also cover errors");
    wait_for_snapshot(5000, |s| {
        waiting(s, "also cover errors", UserTurnStatus::Ready)
    })
    .await;
    // The stream ends without its `Done`.
    drop(call);
    let next = rig.call().await;
    let sent = next.sent();
    assert!(
        sent.contains("also cover errors") && !sent.contains(DEFERRED),
        "{sent}"
    );
    rig.opens_a_review(next).await;
    rig.finish().await;
}

/// A running `!` command is no message: there is nothing for the model to read first.
#[tokio::test]
async fn a_running_shell_command_does_not_hold_the_review_back() {
    let (mut rig, call) = Drafting::new(true).await;
    rig.commands
        .send(Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: "make".into(),
        })
        .unwrap();
    rig.shell.entered.notified().await;
    call.request_approval();
    wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    rig.no_call().await;
    rig.shell.release.notify_one();
    rig.finish().await;
}
