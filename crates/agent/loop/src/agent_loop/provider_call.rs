use super::assistant_turns;
use super::context_breakdown::ContextEstimate;
use super::tool_call_assembly::{TOOL_CALL_LIMIT_ERROR, ToolCallAssembly};
use super::{AgentError, send_error};
use futures::StreamExt;
use miso_core::config::{ModelId, ToolLimits};
use miso_core::model_catalog::{ModelCatalog, ModelInfo};
use miso_core::provider::types::{ProviderError, ProviderEvent, ProviderPause, ProviderUsage};
use miso_core::types::event::SessionDraft;
use miso_core::types::{CallCost, CallUsage, ContextFill, InterruptCause, LiveChange};
use miso_core::types::{ItemId, Session};
use miso_session::LiveSession;
use miso_tools::{ToolInvocation, ToolRegistry};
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

/// The model and prompt as requested, kept across every usage report on this stream.
pub(super) struct CallContext {
    pub(super) model: ModelId,
    pub(super) estimate: ContextEstimate,
}

/// The phase of a Provider Call. Which of stream and tool-call assembly
/// exist is encoded in the variant, so a live stream can never lack an
/// assembly to feed its tool-call events into.
enum CallPhase {
    /// No stream, and no tool calls left over from a previous one.
    Idle,
    /// The provider is opening a stream.
    Starting {
        startup: Startup,
        context: CallContext,
        tool_names: Vec<String>,
        registry: Arc<ToolRegistry>,
        limits: ToolLimits,
        continuation_start: bool,
    },
    /// A provider stream is being consumed; `tools` assembles its tool calls.
    Streaming {
        stream: EventStream,
        context: CallContext,
        tools: ToolCallAssembly,
    },
    /// The stream ended but its tool calls may still await
    /// approval or execution.
    DrainingTools { tools: ToolCallAssembly },
}

impl CallPhase {
    fn tools(&self) -> Option<&ToolCallAssembly> {
        match self {
            CallPhase::Idle | CallPhase::Starting { .. } => None,
            CallPhase::Streaming { tools, .. } | CallPhase::DrainingTools { tools } => Some(tools),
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
/// loop may start its next provider call), with or without deferring an interrupt, or
/// `DrainThenFail`, the stream-failure drain. The call names it; `Work` carries it out.
#[derive(Default)]
pub(super) enum AfterEvent {
    /// The event does not change the latch.
    #[default]
    Unchanged,
    /// Close the latch.
    Close,
    /// Close the latch and interrupt the turn once the response's admitted tools settle:
    /// `Work` holds the deferral.
    CloseAndDeferInterrupt,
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

    /// Request a stream. Once it opens, `next` reports `Started` and the call consumes
    /// it.
    pub(super) fn start(
        &mut self,
        startup: Startup,
        context: CallContext,
        registry: Arc<ToolRegistry>,
        tool_names: Vec<String>,
        limits: ToolLimits,
        continuation_start: bool,
    ) {
        debug_assert!(
            matches!(
                self.phase,
                CallPhase::Idle | CallPhase::DrainingTools { .. }
            ),
            "a call starts only when idle"
        );
        self.phase = CallPhase::Starting {
            startup,
            context,
            tool_names,
            registry,
            limits,
            continuation_start,
        };
    }

    /// Begin consuming `stream`. A call that is not a continuation of the turn's previous
    /// stream starts the turn's call count afresh.
    fn open(
        &mut self,
        stream: EventStream,
        context: CallContext,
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
            context,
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
                    context,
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
                    context,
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

    #[cfg(test)]
    pub(super) fn apply(
        &mut self,
        live: &mut LiveSession,
        event: Option<ProviderEvent>,
    ) -> Result<CallOutcome, AgentError> {
        self.apply_with_plan(live, event, |_, _| Ok(()))
    }

    /// Apply one event (`None` is the stream ending) to the Session. A
    /// terminal event ends the stream, keeping the assembly for tools still
    /// settling and remembering how many calls the turn has seen.
    pub(super) fn apply_with_plan(
        &mut self,
        live: &mut LiveSession,
        event: Option<ProviderEvent>,
        handle_plan: impl FnOnce(&mut LiveSession, &mut ToolCallAssembly) -> Result<(), AgentError>,
    ) -> Result<CallOutcome, AgentError> {
        let CallPhase::Streaming { tools, context, .. } = &mut self.phase else {
            return Ok(CallOutcome::default());
        };
        let (outcome, ended) = apply_event(live, event, tools, &self.models, context, handle_plan)?;
        if ended {
            self.phase = match std::mem::replace(&mut self.phase, CallPhase::Idle) {
                CallPhase::Streaming { tools, .. } => {
                    self.calls_this_turn = tools.calls_seen();
                    CallPhase::DrainingTools { tools }
                }
                other => other,
            };
        }
        Ok(outcome)
    }

    /// Stop the call from any phase: drops a startup, the stream and the assembly.
    pub(super) fn stop(&mut self) {
        self.phase = CallPhase::Idle;
    }
}

/// Publishes the Provider Pause the call is waiting out, or that it is over.
pub(super) fn publish_pause(live: &mut LiveSession, pause: Option<ProviderPause>) {
    if live.session().live().provider_pause() != pause {
        live.change(|draft| draft.emit(LiveChange::ProviderPause(pause)));
    }
}

/// Apply `maybe_event` to the Session. The second value is true when the
/// stream is over.
fn apply_event(
    live: &mut LiveSession,
    maybe_event: Option<ProviderEvent>,
    tool_calls: &mut ToolCallAssembly,
    models: &ModelCatalog,
    context: &CallContext,
    drain_plans: impl FnOnce(&mut LiveSession, &mut ToolCallAssembly) -> Result<(), AgentError>,
) -> Result<(CallOutcome, bool), AgentError> {
    // Any event but another pause, and the stream ending, means the wait is over.
    let pause = match &maybe_event {
        Some(ProviderEvent::Paused(pause)) => Some(*pause),
        _ => None,
    };
    publish_pause(live, pause);
    if live.session().has_submitting_child_results()
        && matches!(
            &maybe_event,
            Some(event) if !matches!(
                event,
                ProviderEvent::Error(_) | ProviderEvent::Usage(_) | ProviderEvent::Paused(_)
            )
        )
    {
        live.change(SessionDraft::accept_submitting_turn_on_first_provider_event)?;
    }
    let rejected_children = matches!(&maybe_event, None | Some(ProviderEvent::Error(_)))
        && live.session().has_submitting_child_results();
    if rejected_children {
        live.change(|draft| draft.apply_certain_decider(Session::revert_child_results));
    }
    let mut outcome = CallOutcome::default();
    let ended = match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            live.change(|draft| assistant_turns::accept_and_stream_text(draft, &delta))?;
            false
        }
        Some(ProviderEvent::ReasoningSummaryDelta { provider_id, delta }) => {
            live.change(SessionDraft::accept_submitting_turn_on_first_provider_event)?;
            assistant_turns::stream_reasoning(live, provider_id, &delta)?;
            false
        }
        Some(ProviderEvent::ReasoningStarted { provider_id }) => {
            live.change(SessionDraft::accept_submitting_turn_on_first_provider_event)?;
            assistant_turns::start_reasoning(live, provider_id)?;
            false
        }
        Some(ProviderEvent::ReasoningDone(reasoning)) => {
            live.change(SessionDraft::accept_submitting_turn_on_first_provider_event)?;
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
            live.change(SessionDraft::accept_submitting_turn_on_first_provider_event)?;
            false
        }
        Some(ProviderEvent::ToolCallStarted {
            item_id,
            call_id,
            name,
        }) => {
            let assembled = live.change(|draft| {
                draft.accept_submitting_turn_on_first_provider_event()?;
                Ok::<_, AgentError>(tool_calls.start(draft, item_id, call_id, name))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            false
        }
        Some(ProviderEvent::ToolCallArgumentsDelta { item_id, delta }) => {
            let assembled = live.change(|draft| {
                draft.accept_submitting_turn_on_first_provider_event()?;
                Ok::<_, AgentError>(tool_calls.append_delta(draft, &item_id, delta))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            drain_plans(live, tool_calls)?;
            outcome.admit = tool_calls.take_admissible();
            false
        }
        Some(ProviderEvent::ToolCallArgumentsDone { item_id, arguments }) => {
            let assembled = live.change(|draft| {
                draft.accept_submitting_turn_on_first_provider_event()?;
                Ok::<_, AgentError>(tool_calls.complete(draft, &item_id, arguments))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            drain_plans(live, tool_calls)?;
            outcome.admit = tool_calls.take_admissible();
            false
        }
        Some(ProviderEvent::Paused(_)) => false,
        Some(ProviderEvent::Usage(usage)) => {
            let CallContext { model, estimate } = context;
            let usage = call_usage(usage, models.lookup(model));
            let breakdown = Arc::new(estimate.report(model, usage));
            live.change(|draft| {
                draft.apply_certain_decider(|s| s.record_usage(model, usage));
                draft.emit(LiveChange::ContextBreakdown(Some(breakdown)));
            });
            false
        }
        Some(ProviderEvent::Done { .. }) => {
            let had_tool_calls = tool_calls.has_calls();
            let overflowed = tool_calls.overflowed();
            live.change(|draft| {
                draft.accept_submitting_turn_on_first_provider_event()?;
                tool_calls.fail_incomplete(draft);
                Ok::<(), AgentError>(())
            })?;
            drain_plans(live, tool_calls)?;

            outcome.admit = tool_calls.take_admissible();
            outcome.after = if overflowed {
                let _ = live.change(assistant_turns::await_tools);
                // The turn ends once its executable calls settle; a question that is still
                // waiting is withdrawn rather than offered.
                live.change(|draft| draft.apply_certain_decider(|s| s.withdraw_asked_questions()));
                if live.session().has_open_tool_item() {
                    AfterEvent::CloseAndDeferInterrupt
                } else {
                    live.change(|draft| {
                        draft.interrupt_assistant_turn(InterruptCause::ProviderFailure)
                    });
                    AfterEvent::AfterInterrupt
                }
            } else if live.session().has_open_tool_item() || had_tool_calls {
                let _ = live.change(assistant_turns::await_tools);
                AfterEvent::OpenIf(
                    live.change(|draft| draft.settle_turn(InterruptCause::Steering))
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
            drain_plans(live, tool_calls)?;
            outcome.after = stream_failed(live, rejected_children, Some(err))?;
            true
        }
        None => {
            outcome.failure = Some("provider stream ended without a terminal event".into());
            live.change(|draft| tool_calls.fail_incomplete(draft));
            drain_plans(live, tool_calls)?;
            outcome.after = stream_failed(live, rejected_children, None)?;
            true
        }
    };

    if tool_calls.overflowed() && outcome.failure.is_none() {
        outcome.failure = Some(TOOL_CALL_LIMIT_ERROR.into());
    }
    Ok((outcome, ended))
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
            live.change(|draft| {
                draft.apply_decider(Session::revert_all_submitting_user_turns_to_ready)
            })?;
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
