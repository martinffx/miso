//! Messages still reading their files when a later one is written: a User Shell Call between two
//! messages keeps them in turns of their own, which load at once and are sent in order.

use super::harness::{ChannelProvider, HoldTool};
use super::*;
use miso_core::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use miso_core::types::UserTurnStatus;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Notify;

/// A `read` whose every path is held until the test lets it go.
struct HeldReads {
    definition: ToolDefinition,
    started: mpsc::UnboundedSender<String>,
    held: HashMap<&'static str, Arc<Notify>>,
}

#[async_trait::async_trait]
impl Tool for HeldReads {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let path = arguments["path"].as_str().unwrap().to_owned();
        context.permission(GateRequest::new(arguments)).await?;
        self.started.send(path.clone()).unwrap();
        tokio::select! {
            () = context.cancelled() => Err(ToolError::cancelled()),
            () = self.held[&*path].notified() => match &*path {
                "gone" => Err(ToolError::failure("not_found", "no such file")),
                _ => Ok(format!("text of {path}").into()),
            },
        }
    }
}

struct Rig {
    harness: LoopHarness,
    calls: mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
    a: Arc<Notify>,
    b: Arc<Notify>,
    gone: Arc<Notify>,
    shell: Arc<HoldTool>,
    /// The submission ids of the two messages.
    sent: [uuid::Uuid; 2],
}

fn submit(harness: &LoopHarness, text: &str) -> uuid::Uuid {
    let submission_id = uuid::Uuid::new_v4();
    harness.send(Action::SubmitComposer {
        submission_id,
        text: text.into(),
    });
    submission_id
}

fn statuses(session: &Session) -> Vec<(String, UserTurnStatus)> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .map(|user| (user.text(), user.status()))
        .filter(|(text, _)| text.starts_with("first") || text.starts_with("second"))
        .collect()
}

/// `first @a` is loading, a command has run since, and `second` is written.
async fn two_messages(second: &str) -> Rig {
    let mut rig = around_a_command("first @a", second).await;
    rig.shell.release.notify_one();
    rig.harness
        .session_until(Session::has_recorded_shell_call)
        .await;
    rig
}

/// `first` is loading, a command still runs, and `second` is written after it.
async fn around_a_command(first: &str, second: &str) -> Rig {
    let (started, mut starts) = mpsc::unbounded_channel();
    let [a, b, gone] = [(); 3].map(|()| Arc::new(Notify::new()));
    let reads = HeldReads {
        definition: ToolDefinition {
            name: "read".into(),
            description: "test".into(),
            parameters: serde_json::json!({"type": "object"}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        },
        started,
        held: HashMap::from([("a", a.clone()), ("b", b.clone()), ("gone", gone.clone())]),
    };
    let shell = Arc::new(HoldTool::new("shell"));
    let (provider_calls, calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(provider_calls),
        Arc::new(inert_provider()),
        vec![Arc::new(reads) as Arc<dyn Tool>, shell.clone()],
    );
    let mut next_read = async || {
        tokio::time::timeout(Duration::from_secs(3), starts.recv())
            .await
            .expect("a read starts")
            .unwrap()
    };
    let first_id = submit(&harness, first);
    assert!(first.ends_with(&next_read().await));
    harness.send(Action::SubmitShell {
        submission_id: uuid::Uuid::new_v4(),
        command: "echo".into(),
    });
    shell.entered.notified().await;
    let second_id = submit(&harness, second);
    if second.contains("@b") {
        assert_eq!(next_read().await, "b");
    }
    harness
        .session_until(|session| statuses(session).len() == 2)
        .await;
    Rig {
        harness,
        calls,
        a,
        b,
        gone,
        shell,
        sent: [first_id, second_id],
    }
}

impl Rig {
    /// The one call sends both messages, in the order written.
    async fn sent_together(mut self) {
        tokio::time::timeout(Duration::from_secs(3), self.calls.recv())
            .await
            .expect("the messages are sent")
            .unwrap();
        let session = self.harness.session();
        let sent = statuses(&session);
        assert!(sent[0].0.starts_with("first"), "{sent:?}");
        assert!(
            sent.iter()
                .all(|(_, status)| *status == UserTurnStatus::Submitting),
            "{sent:?}"
        );
        assert!(self.calls.try_recv().is_err(), "one call sends both");
    }

    async fn second_is_ready_but_not_sent(&mut self) {
        self.harness
            .session_until(|session| {
                matches!(
                    statuses(session)[..],
                    [
                        (_, UserTurnStatus::Materializing),
                        (_, UserTurnStatus::Ready)
                    ]
                )
            })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(self.calls.try_recv().is_err(), "the first still loads");
    }
}

#[tokio::test]
async fn a_message_still_loading_is_sent_though_a_later_one_loads_too() {
    let mut rig = two_messages("second @b").await;
    rig.b.notify_one();
    rig.second_is_ready_but_not_sent().await;
    rig.a.notify_one();
    rig.sent_together().await;
}

#[tokio::test]
async fn a_message_without_files_waits_for_the_one_loading_before_it() {
    let mut rig = two_messages("second").await;
    rig.second_is_ready_but_not_sent().await;
    rig.a.notify_one();
    rig.sent_together().await;
}

#[tokio::test]
async fn a_cancel_while_two_messages_load_restores_both() {
    for second in ["second @b", "second"] {
        let mut rig = two_messages(second).await;
        rig.harness.send(rig.harness.cancel_action());
        let session = rig
            .harness
            .session_until(|session| session.pending_restorations().len() == 2)
            .await;
        let texts: Vec<_> = session
            .pending_restorations()
            .iter()
            .flat_map(|turn| turn.items.clone())
            .collect();
        assert_eq!(texts, ["first @a", second]);
        assert!(statuses(&session).is_empty());
        assert!(rig.calls.try_recv().is_err());
    }
}

/// The Client that sent a message finds its failure by the submission id.
#[tokio::test]
async fn a_failed_load_is_reported_against_its_own_message() {
    for second in ["second @b", "second"] {
        let mut rig = around_a_command("first @gone", second).await;
        rig.gone.notify_one();
        let session = rig
            .harness
            .session_until(|session| !session.live().preparation_failures().is_empty())
            .await;
        assert_eq!(
            session.live().preparation_submission(),
            Some(rig.sent[0]),
            "{second}"
        );
        assert_eq!(statuses(&session).len(), 1, "the second goes on");
    }
}

#[tokio::test]
async fn a_cancel_while_the_command_still_runs_restores_both_and_sends_neither() {
    let mut rig = around_a_command("first @a", "second").await;
    rig.harness.send(rig.harness.cancel_action());
    rig.shell.signalled.notified().await;
    rig.shell.release.notify_one();
    let session = rig
        .harness
        .session_until(|session| session.pending_restorations().len() == 2)
        .await;
    assert!(statuses(&session).is_empty());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(rig.calls.try_recv().is_err());
}
