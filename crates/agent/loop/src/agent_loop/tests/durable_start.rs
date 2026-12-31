//! A call a restart would not rerun starts only once the log holds that it is Running.

use super::*;
use miso_core::projection::{PromptProjection, PromptTurn};
use miso_core::tool::Tool;
use miso_core::types::Item;
use miso_tools::{SchedulerEvent, ToolInvocation};

struct Rig {
    live: LiveSession,
    work: Work,
    /// Last, so that the log is still there when the Live Session closes.
    state: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        let work = Work::new(Scheduler::new(), live.session());
        Self { live, work, state }
    }

    /// Gives the Session a turn, so that it has a log.
    fn seeded() -> Self {
        let mut rig = Self::new();
        rig.live
            .change(|draft| miso_session::add_turn(draft, "seed"));
        rig.live.flush_blocking_for_test().unwrap();
        rig
    }

    /// Admits a provider call of `tool` and reduces up to its `Started` event, which is returned.
    async fn starting(&mut self, tool: &Arc<HoldTool>) -> (ItemId, Option<SchedulerEvent>) {
        let name = tool.definition().name.clone();
        let started = self.live.session().start_assistant_turn().unwrap();
        self.live.stream(started).unwrap();
        let id = self.live.change(|draft| {
            draft
                .apply_decider(|s| s.append_provider_tool_call("call", "call", &name, "{}"))
                .unwrap()
        });
        self.work.admit(ToolInvocation::registered(
            0,
            id,
            tool.clone(),
            serde_json::json!({}),
        ));
        (id, self.next_started().await)
    }

    async fn next_started(&mut self) -> Option<SchedulerEvent> {
        loop {
            let event = self.work.next_event().await;
            if matches!(event, Some(SchedulerEvent::Started { .. })) {
                return event;
            }
            self.work.reduce(&mut self.live, event).await.unwrap();
        }
    }
}

/// Lets every task that can go on do so, so a released tool would have run.
async fn settle_tasks() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

fn ran(tool: &HoldTool) -> bool {
    futures::FutureExt::now_or_never(tool.entered.notified()).is_some()
}

#[tokio::test]
async fn a_call_a_restart_would_not_rerun_waits_for_the_log_writer() {
    let mut rig = Rig::seeded();
    let tool = Arc::new(HoldTool::new("write"));
    let (_, started) = rig.starting(&tool).await;
    let pause = rig.live.writer_faults_for_test().pause();

    let mut reduce = std::pin::pin!(rig.work.reduce(&mut rig.live, started));
    assert!(futures::poll!(&mut reduce).is_pending());
    settle_tasks().await;
    assert!(!ran(&tool));

    drop(pause);
    reduce.await.unwrap();
    tool.entered.notified().await;
}

#[tokio::test]
async fn read_and_skill_start_without_waiting_for_the_log_writer() {
    for name in ["read", "skill"] {
        let mut rig = Rig::seeded();
        let tool = Arc::new(HoldTool::new(name));
        let (_, started) = rig.starting(&tool).await;
        let _pause = rig.live.writer_faults_for_test().pause();

        let reduce = std::pin::pin!(rig.work.reduce(&mut rig.live, started));
        assert!(futures::poll!(reduce).is_ready(), "{name} waited");
        tool.entered.notified().await;
    }
}

#[tokio::test]
async fn a_call_does_not_run_when_the_log_never_opened() {
    let mut rig = Rig::new();
    // A directory where the log belongs, so that opening it fails.
    let log = rig.live.store().log_path(rig.live.session().id());
    assert!(log.starts_with(rig.state.path()));
    std::fs::create_dir_all(log).unwrap();
    rig.live
        .change(|draft| miso_session::add_turn(draft, "seed"));
    let tool = Arc::new(HoldTool::new("write"));
    let (id, started) = rig.starting(&tool).await;

    rig.work.reduce(&mut rig.live, started).await.unwrap();
    settle_tasks().await;

    assert!(!ran(&tool));
    assert_eq!(
        rig.live.session().tool_item_status(id),
        Some(ToolItemStatus::Failed)
    );
}

#[tokio::test]
async fn a_user_shell_call_runs_when_the_log_cannot_be_saved() {
    let mut rig = Rig::new();
    // A directory where the log belongs, so that opening it fails.
    let log = rig.live.store().log_path(rig.live.session().id());
    assert!(log.starts_with(rig.state.path()));
    std::fs::create_dir_all(log).unwrap();
    let tool = Arc::new(HoldTool::new("shell"));
    let mut registry = ToolRegistry::default();
    registry
        .register_all(vec![tool.clone() as Arc<dyn Tool>])
        .unwrap();
    rig.work.submit_shell(&registry, &mut rig.live, "true");
    let started = rig.next_started().await;

    rig.work.reduce(&mut rig.live, started).await.unwrap();
    settle_tasks().await;

    assert!(ran(&tool));
}

/// Hands the test each call's prompt and the sender that drives its stream.
pub(super) struct PromptProvider(
    pub(super) mpsc::UnboundedSender<(PromptProjection, mpsc::UnboundedSender<ProviderEvent>)>,
);

impl Provider for PromptProvider {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (events, stream) = mpsc::unbounded_channel();
        let _ = self.0.send((prompt.clone(), events));
        Box::pin(futures::stream::unfold(stream, |mut stream| async move {
            stream.recv().await.map(|event| (event, stream))
        }))
    }
}

#[tokio::test]
async fn a_failed_write_fails_the_call_without_running_it_and_the_loop_goes_on() {
    let tool = Arc::new(HoldTool::new("write").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (mut harness, faults) = LoopHarness::root_with_writer_faults(
        PromptProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![tool.clone() as Arc<dyn Tool>],
    );
    let submit = |harness: &LoopHarness, text: &str| {
        harness.send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: text.into(),
        })
    };
    submit(&harness, "go");
    let (_, call) = calls.recv().await.unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "write-item".into(),
        call_id: "write-call".into(),
        name: "write".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "write-item".into(),
        arguments: "{}".into(),
    })
    .unwrap();
    call.send(ProviderEvent::Done {
        stop_reason: miso_core::provider::types::StopReason::EndTurn,
    })
    .unwrap();
    let waiting = harness
        .session_until(|session| {
            session.turns().iter().any(|turn| {
                matches!(&**turn, Turn::Assistant(assistant)
                    if assistant.status() == miso_core::types::TurnStatus::AwaitingToolResponse
                        && assistant.items().iter().any(|item| matches!(&**item, Item::Tool(tool)
                            if tool.status() == ToolItemStatus::AwaitingApproval)))
            })
        })
        .await;
    harness.flush().await;

    // The approval is written; the write that marks the call Running fails.
    faults.fail_write_after(1);
    harness.send(Action::ToolApproval {
        tool_item_id: provider_tool(&waiting, "write").unwrap().id,
        decision: miso_core::protocol::Decision::Approve { note: None },
    });

    let (prompt, call) = tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
        .await
        .expect("the loop goes on to answer the failed call")
        .unwrap();
    assert!(
        prompt.turns().iter().any(|turn| matches!(turn,
            PromptTurn::ToolOutput { output, .. }
                if output.contains("earlier write to the session log failed")
                    && output.contains("opened again"))),
        "{:?}",
        prompt.turns()
    );
    assert!(!ran(&tool));

    call.send(ProviderEvent::Done {
        stop_reason: miso_core::provider::types::StopReason::EndTurn,
    })
    .unwrap();
    submit(&harness, "again");
    tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
        .await
        .expect("a later prompt is still answered")
        .unwrap();
}
