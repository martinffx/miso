use super::super::submission::record_queued_mode;
use super::super::{Change, LoopEnv, LoopState, Outcome};
use miso_core::protocol::{AgentError, Reply, ReplySender};
use miso_core::types::{UserMessage, event::Rejection};
use miso_session::LiveSession;
use tokio::sync::mpsc;

/// The source loop owns the pending review until the destination commits its first
/// User Turn. Other approvals wait in its command queue for this decision to settle.
pub(in crate::agent_loop) async fn handoff(
    live: &mut LiveSession,
    destination: mpsc::Sender<(String, ReplySender)>,
    instruction: String,
) -> bool {
    let (reply, accepted) = ReplySender::channel();
    if destination.send((instruction, reply)).await.is_err() {
        live.fail_request("The terminal disconnected before starting the build");
        return false;
    }
    drop(destination);
    match accepted.await {
        Ok(Reply::Accepted { .. }) => {
            live.change(|draft| draft.apply_certain_decider(|s| s.set_active_plan(None)));
            true
        }
        Ok(Reply::Failed { message }) => {
            live.fail_request(message);
            false
        }
        _ => {
            live.fail_request("The Code Session did not accept the approved plan");
            false
        }
    }
}

/// A verified instruction already contains its literal context. Opening the
/// Composer or preparing references would change the text the user approved.
pub(in crate::agent_loop) fn start<P>(
    live: &mut LiveSession,
    state: &mut LoopState<P>,
    env: &LoopEnv,
    instruction: String,
) -> Result<(), AgentError> {
    if !live.session().turns().is_empty() {
        live.record_rejection(Rejection::NotIdle);
        return Ok(());
    }
    if state.choice.set_mode("code", live) != Change::Applied {
        return Ok(());
    }
    let turn = live.change(|draft| {
        let turn =
            draft.apply_decider(|s| s.create_pending_user_turn(UserMessage::new(instruction)))?;
        record_queued_mode(draft);
        Ok::<_, AgentError>(turn)
    })?;
    state
        .work
        .prepare_user_turn(env, state.mcp.registry(), live, turn, false)?;
    live.record_outcome(Outcome::UserTurn);
    Ok(())
}
