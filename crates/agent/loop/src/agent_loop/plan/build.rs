use super::super::submission::record_queued_mode;
use super::super::{
    Change, LoopEnv, LoopState, Outcome, SessionRuleChange, apply_session_rule_change,
    review_outcomes,
};
use crate::command::BuildStart;
use miso_core::protocol::{AgentError, Reply, ReplySender};
use miso_core::provider::trait_def::Provider;
use miso_core::types::{UserMessage, event::Rejection};
use miso_session::LiveSession;
use tokio::sync::mpsc;

/// The source loop owns the pending review until the destination commits its first
/// User Turn. Other approvals wait in its command queue for this decision to settle.
pub(in crate::agent_loop) async fn handoff(
    live: &mut LiveSession,
    destination: mpsc::Sender<(Box<BuildStart>, ReplySender)>,
    start: Box<BuildStart>,
) -> bool {
    let (reply, accepted) = ReplySender::channel();
    if destination.send((start, reply)).await.is_err() {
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
///
/// The planning Session's settings replace the Saved Defaults before the first provider call,
/// and are not saved.
pub(in crate::agent_loop) fn start<P: Provider>(
    live: &mut LiveSession,
    state: &mut LoopState<P>,
    env: &LoopEnv,
    BuildStart {
        plan,
        yolo,
        auto_approval,
    }: BuildStart,
) -> Result<(), AgentError> {
    if !live.session().turns().is_empty() {
        live.record_rejection(Rejection::NotIdle);
        return Ok(());
    }
    if state.choice.set_mode("code", live) != Change::Applied {
        return Ok(());
    }
    if live.session().yolo() != yolo {
        apply_session_rule_change(env.rules.as_ref(), live, SessionRuleChange::Yolo(yolo));
    }
    review_outcomes::carry_auto_approval(
        live,
        state.auto_approval.as_ref(),
        state.auto_approval_toggle.as_ref(),
        auto_approval,
    );
    let mut message = UserMessage::new(plan.instruction());
    message.plan = Some(plan);
    let turn = live.change(|draft| {
        let turn = draft.apply_decider(|s| s.create_pending_user_turn(message))?;
        record_queued_mode(draft);
        Ok::<_, AgentError>(turn)
    })?;
    state
        .work
        .prepare_user_turn(env, state.mcp.registry(), live, turn, false)?;
    live.record_outcome(Outcome::UserTurn);
    Ok(())
}
