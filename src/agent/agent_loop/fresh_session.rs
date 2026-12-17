//! `/clear`: replacing the Session a loop owns.

use super::active_choice::ActiveChoice;
use super::root_subagents::{cancel_children, drain_children};
use super::{
    AgentError, AutoApproval, CallStage, LoopRole, StopPoint, Work, activate_session_rules,
    send_error,
};
use crate::agent::auto_approval::Reviews;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::Outcome;
use crate::agent::shell_permissions::LoopRules;
use crate::provider::trait_def::Provider;
use tokio::sync::watch;

/// Replaces the Session for `/clear` arriving in `stage`: cancels and drains work, recovers the
/// old Session (its final state is saved as the switch happens), ends its reviews, tells the
/// provider the old Session ended, then starts the new one and replies to `requester` once the new Session is
/// published.
pub(super) async fn begin_fresh_session<P: Provider>(
    role: &mut LoopRole,
    live: &mut LiveSession,
    work: &mut Work,
    (choice, reviews): (&ActiveChoice<P>, &mut Reviews),
    rules: &LoopRules,
    auto: (Option<&AutoApproval<P>>, Option<&watch::Sender<bool>>),
    stage: CallStage,
) -> Result<(), AgentError> {
    let (auto_approval, auto_approval_toggle) = auto;
    // The /clear request is put aside so the Interrupted turn and the children's writes reach
    // the log now, not when the request settles.
    let suspended = live.suspend_request();
    cancel_children(role.root_subagents_mut(), live);
    work.stop(live, StopPoint::NewSession(stage)).await?;
    drain_children(role.root_subagents_mut(), live, rules).await?;
    reviews.stop().await;
    choice.end_session(live.session().id());
    live.resume_request(suspended);
    // Beginning the new Session settles the request, so its outcome is recorded first.
    live.record_outcome(Outcome::NewSession { session_id: None });
    let (initial_auto, auto_error) =
        auto_approval.map_or((false, None), AutoApproval::initial_for_live);
    live.begin_new_session(choice.settings().clone(), initial_auto)
        .await;
    if let Some(error) = auto_error {
        send_error(live, error);
    }
    if let Some(toggle) = auto_approval_toggle {
        toggle.send_replace(live.session().auto_approval());
    }
    activate_session_rules(rules, live.session());
    Ok(())
}

/// Records the restorations a Cancel queued (those past the first `before`) as its reply's outcome.
pub(super) fn record_restored(live: &mut LiveSession, before: usize) {
    let turn_ids: Vec<crate::agent::types::TurnId> = live
        .session()
        .pending_restorations()
        .iter()
        .skip(before)
        .map(|turn| turn.turn_id)
        .collect();
    if !turn_ids.is_empty() {
        live.record_outcome(Outcome::Restored { turn_ids });
    }
}
