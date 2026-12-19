use super::assistant_turns;
use super::tool_call_assembly::{TOOL_CALL_LIMIT_ERROR, ToolCallAssembly};
use super::{
    AgentError, fresh_child_assignment, revert_submitting_user_turns, send_error, settle_turn,
};
use crate::agent::live_session::LiveSession;
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{CallCost, CallUsage, ContextFill, InterruptCause};
use crate::agent::types::{ItemId, Session};
use crate::config::{ModelId, ToolLimits};
use crate::model_catalog::{ModelCatalog, ModelInfo};
use crate::provider::types::{ProviderError, ProviderEvent, ProviderUsage};
use crate::tool::{ToolInvocation, ToolRegistry};
use futures::StreamExt;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

type EventStream = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>;

/// The provider's request for a stream, still pending.
pub(super) type Startup = Pin<Box<dyn std::future::Future<Output = EventStream> + Send>>;

/// Where a Provider Call is, as the loop's command handling needs to know it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CallStage {
    /// No stream is open or starting.
    Idle,
    /// The stream is requested but not yet open.
    Starting { continuation_start: bool },
    /// A stream is being consumed.
    Streaming,
}

/// What the call yielded: its stream opened, or the stream produced an event.
pub(super) enum CallEvent {
    /// The startup finished and the call is now `Streaming`.
    Started { continuation_start: bool },
    /// One event of the stream, `None` when it ended.
    Event(Option<ProviderEvent>),
}

/// The phase of a Provider Call. Which of stream and tool-call assembly
/// exist is encoded in the variant, so a live stream can never lack an
/// assembly to feed its tool-call events into, and the "interrupt once the
/// tools settle" flag only exists while tools are draining.
enum CallPhase {
    /// No stream, and no tool calls left over from a previous one.
    Idle,
    /// The provider is opening a stream. `prior` is the phase it replaced (`Idle` or
    /// `DrainingTools`), which comes back if the startup is dropped.
    Starting {
        startup: Startup,
        /// The Model this call was requested on, which prices its usage even if a same-provider
        /// `/model` change lands mid-stream.
        model: ModelId,
        tool_names: Vec<String>,
        registry: Arc<ToolRegistry>,
        limits: ToolLimits,
        continuation_start: bool,
        prior: Prior,
    },
    /// A provider stream is being consumed; `tools` assembles its tool calls.
    Streaming {
        stream: EventStream,
        model: ModelId,
        tools: ToolCallAssembly,
    },
    /// The stream ended (or was cancelled) but its tool calls may still await
    /// approval or execution.
    DrainingTools {
        tools: ToolCallAssembly,
        interrupt_after_tools_settle: bool,
    },
}

/// The phase a startup replaced: only a call that is not streaming can start another.
enum Prior {
    Idle,
    DrainingTools {
        tools: Box<ToolCallAssembly>,
        interrupt_after_tools_settle: bool,
    },
}

impl Prior {
    fn restore(self) -> CallPhase {
        match self {
            Prior::Idle => CallPhase::Idle,
            Prior::DrainingTools {
                tools,
                interrupt_after_tools_settle,
            } => CallPhase::DrainingTools {
                tools: *tools,
                interrupt_after_tools_settle,
            },
        }
    }
}

impl CallPhase {
    fn tools(&self) -> Option<&ToolCallAssembly> {
        match self {
            CallPhase::Idle => None,
            CallPhase::Starting {
                prior: Prior::DrainingTools { tools, .. },
                ..
            } => Some(tools),
            CallPhase::Starting { .. } => None,
            CallPhase::Streaming { tools, .. } | CallPhase::DrainingTools { tools, .. } => {
                Some(tools)
            }
        }
    }
}

/// What the loop must still do after one provider event was applied to the
/// Session: the effects that live outside the Session.
#[derive(Default)]
pub(super) struct CallOutcome {
    /// Tool calls that became admissible, for the scheduler.
    pub(super) admit: Vec<ToolInvocation>,
    /// What follows the event: a start latch move, or the stream-failure drain.
    pub(super) after: AfterEvent,
    /// The stream failure this event revealed: a stream error, an unterminated
    /// stream or a tool-call-limit overflow.
    pub(super) failure: Option<String>,
}

/// What follows a provider event: one of the five start latch moves (the latch says whether the
/// loop may start its next provider call) or `DrainThenFail`, the stream-failure drain. The call
/// names it; `Work` carries it out.
#[derive(Default)]
pub(super) enum AfterEvent {
    /// The event does not change the latch.
    #[default]
    Unchanged,
    /// Close the latch.
    Close,
    /// Read the latch back from the queued User Turns: the turn just ended.
    AfterInterrupt,
    /// Open the latch if true, never close it.
    OpenIf(bool),
    /// The stream failed with provider work still running: cancel and drain
    /// that work, then interrupt the turn, set the latch from the queued User
    /// Turns and report the error, if any.
    DrainThenFail(Option<ProviderError>),
}

/// A Provider Call: one model request's stream, the tool calls it assembles
/// and the calls its turn has seen across continuation streams.
pub(super) struct ProviderCall {
    phase: CallPhase,
    /// Prices and context windows for the usage each call records.
    models: ModelCatalog,
    /// Tool calls seen so far in the current turn, carried across the
    /// continuation streams of a turn to enforce the per-turn call limit.
    calls_this_turn: usize,
}

impl ProviderCall {
    pub(super) fn new(models: ModelCatalog) -> Self {
        Self {
            phase: CallPhase::Idle,
            models,
            calls_this_turn: 0,
        }
    }

    pub(super) fn stage(&self) -> CallStage {
        match &self.phase {
            CallPhase::Starting {
                continuation_start, ..
            } => CallStage::Starting {
                continuation_start: *continuation_start,
            },
            CallPhase::Streaming { .. } => CallStage::Streaming,
            CallPhase::Idle | CallPhase::DrainingTools { .. } => CallStage::Idle,
        }
    }

    /// Request a stream on `model`. Once it opens, `next` reports `Started` and the call consumes
    /// it.
    pub(super) fn start(
        &mut self,
        startup: Startup,
        model: ModelId,
        registry: Arc<ToolRegistry>,
        tool_names: Vec<String>,
        limits: ToolLimits,
        continuation_start: bool,
    ) {
        let prior = match std::mem::replace(&mut self.phase, CallPhase::Idle) {
            CallPhase::DrainingTools {
                tools,
                interrupt_after_tools_settle,
            } => Prior::DrainingTools {
                tools: Box::new(tools),
                interrupt_after_tools_settle,
            },
            other => {
                debug_assert!(
                    matches!(other, CallPhase::Idle),
                    "a call starts only when idle"
                );
                Prior::Idle
            }
        };
        self.phase = CallPhase::Starting {
            startup,
            model,
            tool_names,
            registry,
            limits,
            continuation_start,
            prior,
        };
    }

    /// Begin consuming `stream`. A call that is not a continuation of the turn's previous
    /// stream starts the turn's call count afresh.
    fn open(
        &mut self,
        stream: EventStream,
        model: ModelId,
        registry: Arc<ToolRegistry>,
        tool_names: Vec<String>,
        limits: ToolLimits,
        continuation: bool,
    ) {
        if !continuation {
            self.calls_this_turn = 0;
        }
        let tools = ToolCallAssembly::new(registry, tool_names, limits, self.calls_this_turn);
        self.phase = CallPhase::Streaming {
            stream,
            model,
            tools,
        };
    }

    /// The next thing the call yields: its stream opening, then the stream's events. Pends
    /// forever when the call is neither starting nor streaming.
    ///
    /// Cancel-safe: the startup is polled in place and the phase changes only after it resolves,
    /// so dropping the future (a `select!` arm that lost) loses nothing. The `unreachable!` below
    /// relies on this.
    pub(super) async fn next(&mut self) -> CallEvent {
        match &mut self.phase {
            CallPhase::Starting { startup, .. } => {
                let stream = startup.await;
                let CallPhase::Starting {
                    model,
                    tool_names,
                    registry,
                    limits,
                    continuation_start,
                    ..
                } = std::mem::replace(&mut self.phase, CallPhase::Idle)
                else {
                    unreachable!("the phase was Starting while its startup was polled");
                };
                self.open(
                    stream,
                    model,
                    registry,
                    tool_names,
                    limits,
                    continuation_start,
                );
                CallEvent::Started { continuation_start }
            }
            CallPhase::Streaming { stream, .. } => CallEvent::Event(stream.next().await),
            _ => std::future::pending().await,
        }
    }

    /// Drop a pending startup, restoring the phase it replaced. Does nothing otherwise.
    pub(super) fn drop_startup(&mut self) {
        self.phase = match std::mem::replace(&mut self.phase, CallPhase::Idle) {
            CallPhase::Starting { prior, .. } => prior.restore(),
            other => other,
        };
    }

    /// Session item per provider call id of the assembled tool calls.
    pub(super) fn tool_call_ids(&self) -> HashMap<ItemId, String> {
        self.tools()
            .map(ToolCallAssembly::tool_call_ids)
            .unwrap_or_default()
    }

    pub(super) fn call_count(&self) -> usize {
        self.tools().map_or(0, ToolCallAssembly::call_count)
    }

    fn tools(&self) -> Option<&ToolCallAssembly> {
        self.phase.tools()
    }

    /// Apply one event (`None` is the stream ending) to the Session. A
    /// terminal event ends the stream, keeping the assembly for tools still
    /// settling and remembering how many calls the turn has seen.
    pub(super) fn apply(
        &mut self,
        live: &mut LiveSession,
        event: Option<ProviderEvent>,
    ) -> Result<CallOutcome, AgentError> {
        let CallPhase::Streaming { tools, model, .. } = &mut self.phase else {
            return Ok(CallOutcome::default());
        };
        let (outcome, ended) = apply_event(live, event, tools, &self.models, model)?;
        if let Some(interrupt_after_tools_settle) = ended {
            self.stop_stream(interrupt_after_tools_settle);
            if let CallPhase::DrainingTools { tools, .. } = &self.phase {
                self.calls_this_turn = tools.calls_seen();
            }
        }
        Ok(outcome)
    }

    /// The stream was cancelled: it is dropped but its assembly stays for
    /// whatever tools are still open.
    pub(super) fn cancel(&mut self) {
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

    /// Drop the stream, the assembly and any deferred interrupt.
    pub(super) fn abandon(&mut self) {
        self.phase = CallPhase::Idle;
    }

    /// Takes the interrupt deferred until the response's tools settle, if one is waiting.
    pub(super) fn take_interrupt(&mut self) -> bool {
        match &mut self.phase {
            CallPhase::DrainingTools {
                interrupt_after_tools_settle,
                ..
            } => std::mem::take(interrupt_after_tools_settle),
            _ => false,
        }
    }
}

/// Apply `maybe_event` to the Session. The second value is `Some` when the
/// stream is over, carrying whether to interrupt once its tools settle.
fn apply_event(
    live: &mut LiveSession,
    maybe_event: Option<ProviderEvent>,
    tool_calls: &mut ToolCallAssembly,
    models: &ModelCatalog,
    model: &ModelId,
) -> Result<(CallOutcome, Option<bool>), AgentError> {
    if live.session().has_submitting_child_results()
        && matches!(
            &maybe_event,
            Some(event) if !matches!(event, ProviderEvent::Error(_) | ProviderEvent::Usage(_))
        )
    {
        live.change(accept_submitting_turn_on_first_provider_event)?;
    }
    let rejected_children = matches!(&maybe_event, None | Some(ProviderEvent::Error(_)))
        && live.session().has_submitting_child_results();
    if rejected_children {
        live.change(|draft| draft.apply_certain_decider(Session::revert_child_results));
    }
    let mut outcome = CallOutcome::default();
    let mut interrupt_after_tools_settle = false;
    let ended = match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            live.change(|draft| assistant_turns::accept_and_stream_text(draft, &delta))?;
            false
        }
        Some(ProviderEvent::ReasoningSummaryDelta { provider_id, delta }) => {
            live.change(accept_submitting_turn_on_first_provider_event)?;
            assistant_turns::stream_reasoning(live, provider_id, &delta)?;
            false
        }
        Some(ProviderEvent::ReasoningStarted { provider_id }) => {
            live.change(accept_submitting_turn_on_first_provider_event)?;
            assistant_turns::start_reasoning(live, provider_id)?;
            false
        }
        Some(ProviderEvent::ReasoningDone(reasoning)) => {
            live.change(accept_submitting_turn_on_first_provider_event)?;
            assistant_turns::complete_reasoning(
                live,
                reasoning.provider_id,
                reasoning.summaries,
                reasoning.content,
                reasoning.encrypted_content,
            )?;
            false
        }
        Some(ProviderEvent::ReasoningTextDelta { .. }) => {
            // Provider-only event support is intentionally ahead of Agent persistence and rendering.
            live.change(accept_submitting_turn_on_first_provider_event)?;
            false
        }
        Some(ProviderEvent::ToolCallStarted {
            item_id,
            call_id,
            name,
        }) => {
            let assembled = live.change(|draft| {
                accept_submitting_turn_on_first_provider_event(draft)?;
                Ok::<_, AgentError>(tool_calls.start(draft, item_id, call_id, name))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            false
        }
        Some(ProviderEvent::ToolCallArgumentsDelta { item_id, delta }) => {
            let assembled = live.change(|draft| {
                accept_submitting_turn_on_first_provider_event(draft)?;
                Ok::<_, AgentError>(tool_calls.append_delta(draft, &item_id, delta))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            outcome.admit = tool_calls.take_admissible();
            false
        }
        Some(ProviderEvent::ToolCallArgumentsDone { item_id, arguments }) => {
            let assembled = live.change(|draft| {
                accept_submitting_turn_on_first_provider_event(draft)?;
                Ok::<_, AgentError>(tool_calls.complete(draft, &item_id, arguments))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            outcome.admit = tool_calls.take_admissible();
            false
        }
        Some(ProviderEvent::Usage(usage)) => {
            let usage = call_usage(usage, models.lookup(model));
            live.change(|draft| draft.apply_certain_decider(|s| s.record_usage(usage)));
            false
        }
        Some(ProviderEvent::Done { .. }) => {
            let had_tool_calls = tool_calls.has_calls();
            let overflowed = tool_calls.overflowed();
            live.change(|draft| {
                accept_submitting_turn_on_first_provider_event(draft)?;
                tool_calls.fail_incomplete(draft);
                Ok::<(), AgentError>(())
            })?;
            outcome.admit = tool_calls.take_admissible();
            outcome.after = if overflowed {
                let _ = live.change(assistant_turns::await_tools);
                // The turn ends once its executable calls settle; a question that is still
                // waiting is withdrawn rather than offered.
                live.change(|draft| draft.apply_certain_decider(|s| s.withdraw_asked_questions()));
                if live.session().has_open_tool_item() {
                    interrupt_after_tools_settle = true;
                    AfterEvent::Close
                } else {
                    live.change(|draft| {
                        assistant_turns::interrupt(draft, InterruptCause::ProviderFailure)
                    });
                    AfterEvent::AfterInterrupt
                }
            } else if live.session().has_open_tool_item() || had_tool_calls {
                let _ = live.change(assistant_turns::await_tools);
                AfterEvent::OpenIf(
                    live.change(|draft| settle_turn(draft, InterruptCause::Steering))
                        .opens_latch(),
                )
            } else {
                live.change(assistant_turns::finalize)?;
                AfterEvent::AfterInterrupt
            };
            true
        }
        Some(ProviderEvent::Error(err)) => {
            outcome.failure = Some(err.to_string());
            live.change(|draft| tool_calls.fail_incomplete(draft));
            outcome.after = stream_failed(live, rejected_children, Some(err))?;
            true
        }
        None => {
            outcome.failure = Some("provider stream ended without a terminal event".into());
            live.change(|draft| tool_calls.fail_incomplete(draft));
            outcome.after = stream_failed(live, rejected_children, None)?;
            true
        }
    };
    if tool_calls.overflowed() && outcome.failure.is_none() {
        outcome.failure = Some(TOOL_CALL_LIMIT_ERROR.into());
    }
    Ok((outcome, ended.then_some(interrupt_after_tools_settle)))
}

/// Prices one call: Billed when the Provider billed it, else Estimated from the catalog's price,
/// else Unknown. Context Fill is the prompt against the catalog's input limit when it has one,
/// else `input + output` against its context window.
fn call_usage(usage: ProviderUsage, info: Option<ModelInfo>) -> CallUsage {
    let price = info.and_then(|info| info.price);
    let cost = match (usage.billed, price) {
        (Some(billed), _) => CallCost::Billed(billed),
        (None, Some(price)) => CallCost::Estimated(price.estimate(usage.tokens)),
        (None, None) => CallCost::Unknown,
    };
    let context = match info.and_then(|info| info.input_limit) {
        Some(limit) => ContextFill {
            used: usage.tokens.input,
            window: Some(limit),
        },
        None => ContextFill {
            used: usage.tokens.input.saturating_add(usage.tokens.output),
            window: info.and_then(|info| info.context),
        },
    };
    CallUsage {
        tokens: usage.tokens,
        cost,
        context,
    }
}

/// The stream failed (`error`) or ended without a terminal event (`None`).
/// A failure before the turn was accepted reverts its User Turns and gives
/// up the start latch; otherwise provider tool work is left for the loop to
/// drain.
fn stream_failed(
    live: &mut LiveSession,
    rejected_children: bool,
    error: Option<ProviderError>,
) -> Result<AfterEvent, AgentError> {
    let user_turn = live.session().has_submitting_user_turn();
    if (user_turn || rejected_children) && !live.session().is_in_flight() {
        if user_turn {
            live.change(revert_submitting_user_turns)?;
        }
        if let Some(error) = error {
            // A call that carried the user's message failed as a plain provider error; only a
            // call that carried nothing but Subagent results says what it was delivering.
            let error = if user_turn {
                AgentError::Provider(error)
            } else {
                AgentError::Other(format!(
                    "delivering Subagent results failed: {}",
                    AgentError::Provider(error)
                ))
            };
            send_error(live, error);
        }
        return Ok(AfterEvent::Close);
    }
    Ok(AfterEvent::DrainThenFail(error))
}

pub(super) fn accept_submitting_turn_on_first_provider_event(
    draft: &mut SessionDraft,
) -> Result<(), AgentError> {
    let accepted_child_results = draft.apply_certain_decider(Session::accept_child_results);
    let session = draft.session();
    if fresh_child_assignment(session)
        || (accepted_child_results && !session.has_active_assistant_turn())
    {
        assistant_turns::start(draft)?;
    }
    let session = draft.session();
    if session.has_submitting_user_turn()
        && (!session.has_active_assistant_turn() || accepted_child_results)
    {
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&s.submitting_user_turn_ids()))?;
        if !draft.session().has_active_assistant_turn() {
            assistant_turns::start(draft)?;
        }
    }
    Ok(())
}
