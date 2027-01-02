use super::harness::{ChannelProvider, HoldTool, LoopHarness, seed};
use super::tool_call_assembly::ToolCallAssembly;
use super::*;
use miso_core::identity::Same;
use miso_core::project::Project;
use miso_core::provider::types::ProviderEvent;
use miso_core::types::ItemId;
use miso_core::types::ToolItemStatus;
use miso_core::types::Turn;
use miso_core::types::event::SessionDraft;
use miso_session::SessionStore;
use miso_session::StartupSessionMode;
use std::num::NonZeroUsize;
use std::pin::Pin;

fn shell_assembly(allowed_tool_names: Vec<String>, limits: ToolLimits) -> ToolCallAssembly {
    ToolCallAssembly::new(
        Arc::new(miso_tools::test_registry()),
        allowed_tool_names,
        limits,
        0,
    )
}

/// A Provider Call consuming a stream that never yields, for driving `apply` by hand.
async fn streaming_call(allowed_tool_names: Vec<String>) -> ProviderCall {
    let mut call = ProviderCall::new(miso_core::model_catalog::ModelCatalog::empty());
    let registry = Arc::new(miso_tools::test_registry());
    let prompt = miso_core::projection::PromptProjection::new(
        miso_core::prompt::SystemContext::from_prompt_body("test"),
        Vec::new(),
    );
    let estimate = context_breakdown::ContextEstimate::measure(
        &prompt,
        &InstructionSet::default(),
        &registry,
        "code",
    );
    call.start(
        Box::pin(std::future::ready(Box::pin(futures::stream::pending()) as _)),
        provider_call::CallContext {
            model: CallSettings::default().model,
            estimate,
        },
        registry,
        allowed_tool_names,
        ToolLimits::default(),
        None,
    );
    call.next().await;
    call
}

/// A provider whose single scripted call issues one tool call to `"hold"`;
/// any later call (the native continuation started once that tool settles)
/// just blocks forever, since this test never needs to observe it.
struct HoldToolCallProvider(std::sync::atomic::AtomicUsize);
impl Provider for HoldToolCallProvider {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &miso_core::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return Box::pin(futures::stream::pending());
        }
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "hold-item".into(),
                call_id: "hold-call".into(),
                name: "hold".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "hold-item".into(),
                arguments: "{}".into(),
            },
            ProviderEvent::Done {
                stop_reason: miso_core::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

/// Waits for the reply to a request and returns why it was rejected, if it was.
pub(super) async fn rejection_of(
    receiver: tokio::sync::oneshot::Receiver<miso_core::protocol::Reply>,
) -> Option<miso_core::types::event::Rejection> {
    let reply = tokio::time::timeout(std::time::Duration::from_secs(3), receiver)
        .await
        .expect("a reply arrives")
        .expect("the reply is sent");
    match reply {
        miso_core::protocol::Reply::Rejected { reason } => Some(reason),
        _ => None,
    }
}

mod acp_children;
mod approval_decisions;
mod auto_approval;
mod auto_approval_actions;
mod auto_approval_child;
mod auto_approval_mcp;
mod auto_approval_unsandboxed;
mod auto_approval_yolo;
mod child_messages;
mod child_requests;
mod child_user_shell;
mod close_report;
mod delegated_messages;
mod durable_start;
mod durable_stop;
mod idle_history;
mod idle_reads;
mod integration;
mod later_assignment;
mod loading_messages;
mod overflow_interrupt;
mod publishing;
mod reference_materialization;
mod refusals;
mod request_replies;
mod resume;
mod shell_protocol_errors;
mod shell_stream_failure;
mod skills_and_settlement;
mod todo_settlement;
mod tool_progress;

/// An inert placeholder provider for a `LoopHarness::root`/`root_resumed`
/// argument the test never drives (its `stream()` is invoked but fed no
/// events, so it just blocks -- harmless for tests that finish before a
/// provider call would matter).
fn inert_provider() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

fn shell_approval() -> miso_core::tool::ApprovalRequest {
    miso_core::tool::ApprovalRequest {
        subject: miso_core::tool::ApprovalSubject::Other,
        title: "Run shell command".into(),
        details: serde_json::json!({}),
    }
}

/// The first provider-owned tool item named `name` in `session`.
fn provider_tool<'a>(session: &'a Session, name: &str) -> Option<&'a miso_core::types::ToolItem> {
    session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
                miso_core::types::Item::Tool(tool) if tool.name() == name => Some(tool),
                _ => None,
            }),
            _ => None,
        })
}

/// Starts a provider call that issues one approval-gated `shell` tool call and
/// leaves its stream open, then returns the sender driving that stream and the
/// shell item's id once it is awaiting approval.
async fn open_stream_awaiting_shell_approval(
    harness: &mut LoopHarness,
    calls: &mut mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) -> (mpsc::UnboundedSender<ProviderEvent>, uuid::Uuid) {
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "first".into(),
    });
    let call = tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "shell-item".into(),
        call_id: "shell-call".into(),
        name: "shell".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "shell-item".into(),
        arguments: r#"{"command":"pwd"}"#.into(),
    })
    .unwrap();
    let awaiting = harness
        .session_until(|session| {
            provider_tool(session, "shell")
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
        })
        .await;
    let session = awaiting;
    (call, provider_tool(&session, "shell").unwrap().id)
}
