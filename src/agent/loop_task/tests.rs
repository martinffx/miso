use super::harness::{ChannelProvider, HoldTool, LoopHarness, seed};
use super::root_subagents::root_scoped_command;
use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::identity::Same;
use crate::project::Project;
use crate::session_store::SessionStore;
use std::num::NonZeroUsize;

fn shell_assembly(allowed_tool_names: Vec<String>, limits: ToolLimits) -> ToolCallAssembly {
    ToolCallAssembly::new(
        Arc::new(crate::agent::projection::test_registry()),
        allowed_tool_names,
        limits,
        0,
    )
}

/// A provider whose single scripted call issues one tool call to `"hold"`;
/// any later call (the native continuation started once that tool settles)
/// just blocks forever, since this test never needs to observe it.
struct HoldToolCallProvider(std::sync::atomic::AtomicUsize);
impl Provider for HoldToolCallProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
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
                stop_reason: crate::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

/// The decision rejection the Agent published for one prompt, if any.
pub(super) fn rejection_of(
    session: &crate::agent::types::Session,
    owner: uuid::Uuid,
    tool_item_id: ItemId,
) -> Option<DecisionRejection> {
    use crate::agent::types::{PromptFailure, PromptKey};
    match session
        .live()
        .prompt_failures()
        .get(&PromptKey {
            session_id: owner,
            tool_item_id,
        })
        .map(|failure| &**failure)
    {
        Some(PromptFailure::Decision(reason)) => Some(*reason),
        _ => None,
    }
}

mod support;
use support::*;

mod approval_decisions;
mod publishing;
mod reference_materialization;
mod shell_protocol_errors;
mod shell_stream_failure;
mod skills_and_settlement;
mod todo_settlement;
