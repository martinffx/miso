use super::tool_call_assembly::ToolCallAssembly;
use crate::provider::types::ProviderEvent;
use std::pin::Pin;

/// The provider-call phase of a loop. Which of stream and tool-call assembly
/// exist is encoded in the variant, so a live stream can never lack an
/// assembly to feed its tool-call events into, and the "interrupt once the
/// tools settle" flag only exists while tools are draining.
pub(super) enum CallPhase {
    /// No stream, and no tool calls left over from a previous one.
    Idle,
    /// A provider stream is being consumed; `tools` assembles its tool calls.
    Streaming {
        stream: Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        tools: ToolCallAssembly,
    },
    /// The stream ended (or was cancelled) but its tool calls may still await
    /// approval or execution.
    DrainingTools {
        tools: ToolCallAssembly,
        interrupt_after_tools_settle: bool,
    },
}

pub(super) struct CallState {
    pub(super) phase: CallPhase,
    /// Tool calls seen so far in the current turn, carried across the
    /// continuation streams of a turn to enforce the per-turn call limit.
    pub(super) calls_this_turn: usize,
}

impl CallState {
    pub(super) fn new() -> Self {
        Self {
            phase: CallPhase::Idle,
            calls_this_turn: 0,
        }
    }

    pub(super) fn is_streaming(&self) -> bool {
        matches!(self.phase, CallPhase::Streaming { .. })
    }

    pub(super) fn tools(&self) -> Option<&ToolCallAssembly> {
        match &self.phase {
            CallPhase::Idle => None,
            CallPhase::Streaming { tools, .. } | CallPhase::DrainingTools { tools, .. } => {
                Some(tools)
            }
        }
    }

    pub(super) fn start_stream(
        &mut self,
        stream: Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        tools: ToolCallAssembly,
    ) {
        self.phase = CallPhase::Streaming { stream, tools };
    }

    /// The stream finished: keep its assembly for tools still settling and
    /// remember how many calls the turn has seen.
    pub(super) fn end_stream(&mut self, interrupt_after_tools_settle: bool) {
        self.stop_stream(interrupt_after_tools_settle);
        if let CallPhase::DrainingTools { tools, .. } = &self.phase {
            self.calls_this_turn = tools.calls_seen();
        }
    }

    /// The stream was cancelled: it is dropped but its assembly stays for
    /// whatever tools are still open.
    pub(super) fn cancel_stream(&mut self) {
        self.stop_stream(false);
    }

    fn stop_stream(&mut self, interrupt_after_tools_settle: bool) {
        self.phase = match std::mem::replace(&mut self.phase, CallPhase::Idle) {
            CallPhase::Streaming { tools, .. } => CallPhase::DrainingTools {
                tools,
                interrupt_after_tools_settle,
            },
            other => other,
        };
    }

    /// Drop the stream, the assembly and any pending interrupt.
    pub(super) fn drop_all(&mut self) {
        self.phase = CallPhase::Idle;
    }

    pub(super) fn interrupt_pending(&self) -> bool {
        matches!(
            self.phase,
            CallPhase::DrainingTools {
                interrupt_after_tools_settle: true,
                ..
            }
        )
    }

    pub(super) fn clear_interrupt(&mut self) {
        if let CallPhase::DrainingTools {
            interrupt_after_tools_settle,
            ..
        } = &mut self.phase
        {
            *interrupt_after_tools_settle = false;
        }
    }
}
