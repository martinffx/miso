//! Test doubles: providers a test drives by hand and a tool it holds open.

use super::*;

/// Each `stream()` call hands the test a fresh event channel to drive, so a
/// test can interleave other setup (corrupting a file, releasing a tool)
/// between individual provider events within one call.
#[derive(Clone)]
pub(in crate::agent_loop) struct ChannelProvider(
    pub(in crate::agent_loop) mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>,
);
impl Provider for ChannelProvider {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &miso_core::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = self.0.send(tx);
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

/// Answers every call with the same text and usage at once, and counts the calls.
pub(in crate::agent_loop) struct CountingProvider(pub(in crate::agent_loop) Arc<AtomicUsize>);
impl CountingProvider {
    /// The input tokens each call reports.
    pub(in crate::agent_loop) const INPUT: u64 = 100;
}
impl Provider for CountingProvider {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &miso_core::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(futures::stream::iter([
            ProviderEvent::TextDelta("answer".into()),
            ProviderEvent::Usage(ProviderUsage {
                tokens: TokenCounts {
                    input: Self::INPUT,
                    ..TokenCounts::default()
                },
                billed: None,
            }),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]))
    }
}

/// A tool that blocks until released, notifying distinct signals for "entered"
/// (permission granted, execution began) and "signalled" (cancellation was
/// observed while still waiting to be released). It always finishes `Ok`,
/// cancelled or not, so a cancelled-but-cooperative tool settles as `Completed`
/// rather than `Interrupted` — matching a real commit-style tool.
pub struct HoldTool {
    definition: ToolDefinition,
    pub entered: Arc<Notify>,
    pub(in crate::agent_loop) signalled: Arc<Notify>,
    pub release: Arc<Notify>,
    executions: Arc<AtomicUsize>,
    approval: Option<ApprovalRequest>,
    output: ToolOutput,
}
impl HoldTool {
    pub fn new(name: &str) -> Self {
        Self {
            definition: ToolDefinition {
                name: name.into(),
                description: "test".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            entered: Arc::new(Notify::new()),
            signalled: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            executions: Arc::new(AtomicUsize::new(0)),
            approval: None,
            output: "held".into(),
        }
    }

    /// Makes the tool approval-gated: `permission()` then blocks (before
    /// `entered` fires) until the loop has approved the call
    /// (`Action::ToolApproval`) or a permission rule has.
    pub(in crate::agent_loop) fn approval(mut self, approval: ApprovalRequest) -> Self {
        self.approval = Some(approval);
        self
    }

    /// Which Modes are offered the tool (default: all).
    pub(in crate::agent_loop) fn eligibility(mut self, eligibility: ToolEligibility) -> Self {
        self.definition.eligibility = eligibility;
        self
    }

    /// The argument schema (default: any object).
    pub(in crate::agent_loop) fn parameters(mut self, parameters: serde_json::Value) -> Self {
        self.definition.parameters = parameters;
        self
    }

    /// The output returned once released (default: the text `"held"`).
    pub fn output(mut self, output: impl Into<ToolOutput>) -> Self {
        self.output = output.into();
        self
    }

    /// How many times `execute` has been called. Lets a test assert a retried
    /// checkpoint replays a captured result instead of re-invoking the tool.
    pub(in crate::agent_loop) fn executions(&self) -> usize {
        self.executions.load(Ordering::SeqCst)
    }
}
#[async_trait::async_trait]
impl Tool for HoldTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        args: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        context
            .permission(GateRequest {
                approval: self.approval.clone(),
                ..GateRequest::new(args)
            })
            .await?;
        self.entered.notify_one();
        tokio::select! {
            _ = context.cancelled() => {
                self.signalled.notify_one();
                self.release.notified().await;
            }
            _ = self.release.notified() => {}
        }
        Ok(self.output.clone())
    }
}
