//! A Delegated Result goes on the next prompt. The CLI keeps the conversation,
//! so sending an old transcript here would repeat work it may already have done.
use miso_core::config::ToolLimits;
use miso_core::projection::delegated_result_input;
use miso_core::protocol::{AgentError, Outcome};
use miso_core::types::{
    LiveChange, ResultDeliveryState, Session, SessionRuntime, Turn, UserMessage,
};
use miso_session::LiveSession;

pub(in crate::agent_loop) fn wakes(session: &Session) -> bool {
    session.delegation().is_none()
        && matches!(session.runtime(), SessionRuntime::Acp { .. })
        && !session.continuation().holds()
        && !session.last_turn_interrupted()
        && super::super::resume::has_waking_result(session)
}

/// Keep the selected results Submitting until the CLI finishes. A result that
/// arrives during this prompt stays Pending for the following one.
pub(super) fn begin(
    live: &mut LiveSession,
    message: Option<UserMessage>,
    limits: &ToolLimits,
) -> Result<String, AgentError> {
    let mut draft = live.draft();
    draft.emit(LiveChange::Error(None));
    let mut parts = Vec::new();
    if draft.session().has_pending_child_results() {
        draft.apply_certain_decider(Session::select_child_results);
        for turn in draft.session().turns() {
            if let Turn::DelegatedResult(result) = &**turn
                && result.attribution().delivery == ResultDeliveryState::Submitting
            {
                parts.push(delegated_result_input(result.attribution(), limits));
            }
        }
    }
    if let Some(message) = message {
        parts.push(message.content.clone());
        if let Some(piped) = &message.piped {
            parts.push(piped.as_str().into());
        }
        let id = draft.apply_decider(|s| s.create_pending_user_turn(message))?;
        draft.apply_decider(|s| s.mark_user_turn_ready(id))?;
        let ids = draft.apply_certain_decider(Session::select_ready_user_turns);
        draft.apply_decider(|s| s.mark_submitting_user_turns_done(&ids))?;
        live.record_outcome(Outcome::UserTurn);
    }
    draft.start_assistant_turn()?;
    live.commit_or_report(draft);
    // Release the request batch before the driver's durability barrier.
    live.finish_request();
    Ok(parts.join("\n\n"))
}
