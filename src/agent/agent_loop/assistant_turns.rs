//! The loop's assistant-turn steps: each decides against the Session, then folds the decision in
//! (a `LiveDelta` through `stream`, the leaving-Streaming events through a draft commit).

use crate::agent::live_session::LiveSession;
use crate::agent::protocol::AgentError;
use crate::agent::types::AssistantTurnUpdateError;
use crate::agent::types::Session;
use crate::agent::types::event::{LiveDelta, SessionDraft};

/// Starts a Streaming assistant turn on `draft`; the delta is applied in memory and published with
/// the draft's commit.
pub(super) fn start(draft: &mut SessionDraft) -> Result<(), AgentError> {
    let delta = draft
        .session()
        .start_assistant_turn()
        .map_err(AgentError::from)?;
    draft
        .stream(&delta)
        .map_err(|error| AgentError::from(AssistantTurnUpdateError::from(error)))
}

/// Streams a delta into the live Session; `None` is a no-op that publishes nothing.
fn stream(live: &mut LiveSession, delta: Option<LiveDelta>) -> Result<(), AgentError> {
    match delta {
        Some(delta) => live
            .stream(delta)
            .map_err(|error| AgentError::from(AssistantTurnUpdateError::from(error))),
        None => Ok(()),
    }
}

/// Accepts the submitting turn on a provider's first event, then streams a response text delta,
/// all on `draft`: the first event publishes once.
pub(super) fn accept_and_stream_text(
    draft: &mut SessionDraft,
    text: &str,
) -> Result<(), AgentError> {
    super::provider_call::accept_submitting_turn_on_first_provider_event(draft)?;
    match draft.session().response_text_delta(text) {
        Some(delta) => draft
            .stream(&delta)
            .map_err(|error| AgentError::from(AssistantTurnUpdateError::from(error))),
        None => Ok(()),
    }
}

/// Streams a reasoning delta, except one that changes a reasoning item a tool call already put in
/// the log: that is committed as an event instead, so the log keeps the item's new state.
fn stream_or_log_reasoning(
    live: &mut LiveSession,
    delta: Option<LiveDelta>,
) -> Result<(), AgentError> {
    let Some(delta) = delta else {
        return Ok(());
    };
    match live.session().logged_reasoning_change(&delta) {
        Some(event) => {
            let mut draft = live.draft();
            draft
                .apply([event])
                .map_err(|error| AgentError::from(AssistantTurnUpdateError::from(error)))?;
            live.commit_or_report(draft);
            Ok(())
        }
        None => stream(live, Some(delta)),
    }
}

pub(super) fn stream_reasoning(
    live: &mut LiveSession,
    provider_id: Option<String>,
    text: &str,
) -> Result<(), AgentError> {
    let delta = live.session().reasoning_summary_delta(provider_id, text);
    stream_or_log_reasoning(live, delta)
}

pub(super) fn start_reasoning(
    live: &mut LiveSession,
    provider_id: Option<String>,
) -> Result<(), AgentError> {
    let delta = live.session().start_reasoning_delta(provider_id);
    stream(live, delta)
}

pub(super) fn complete_reasoning(
    live: &mut LiveSession,
    provider_id: Option<String>,
    summaries: Vec<String>,
    content: Vec<String>,
    encrypted_content: Option<String>,
) -> Result<(), AgentError> {
    let delta =
        live.session()
            .complete_reasoning_delta(provider_id, summaries, content, encrypted_content);
    stream_or_log_reasoning(live, delta)
}

pub(super) fn await_tools(draft: &mut SessionDraft) -> bool {
    draft.apply_certain_decider(Session::await_tool_response)
}

pub(super) fn resume(draft: &mut SessionDraft) -> bool {
    draft.apply_certain_decider(Session::resume_assistant_continuation)
}

pub(super) fn finalize(draft: &mut SessionDraft) -> Result<(), AgentError> {
    draft
        .apply_decider(Session::finalize_assistant_turn)
        .map_err(AgentError::from)
}

pub(super) fn interrupt(draft: &mut SessionDraft) {
    draft.apply_certain_decider(Session::interrupt_assistant_turn);
}
