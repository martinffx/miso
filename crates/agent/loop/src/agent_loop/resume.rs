//! Takes up the work a stop of Miso cut off. Recovery has left a cut-off turn awaiting its tools;
//! the calls it left open go through the registry, scheduler and gate again, so that nothing runs
//! on an approval given before the restart. A root also starts its Subagents whose Assignment is
//! still open.

use super::root_subagents::launch_context;
use super::tool_call_assembly::ToolCallAssembly;
use super::{LoopRole, LoopState, send_error};
use miso_core::prompt::PromptModeRegistry;
use miso_core::protocol::AgentError;
use miso_core::tool::ToolResult;
use miso_core::types::{Item, ResultDeliveryState, Session, ToolItem, ToolItemStatus, Turn};
use miso_session::LiveSession;
use std::sync::Arc;

/// The Mode a root starts in: the logged one while cut-off work or a question waits on it, else
/// `saved`, the Saved Default. Work whose Mode no longer exists, or was never logged (v0.1.0), is
/// ended, since another Mode may offer it tools it was not to have.
pub(super) fn opening_mode(
    live: &mut LiveSession,
    modes: &PromptModeRegistry,
    saved: String,
) -> String {
    if !live.session().has_work_to_continue() {
        return saved;
    }
    let why = match live.session().logged_mode() {
        Some(logged) if modes.get(logged).is_some() => return logged.to_owned(),
        Some(logged) => format!("Mode '{logged}' no longer exists"),
        None => "An older Miso did not record this Session's Mode".to_owned(),
    };
    // With only Subagents open, main has nothing of its own to end.
    if !live.session().has_own_work_to_continue() {
        return saved;
    }
    live.change(|draft| draft.apply_certain_decider(Session::abandon_cut_off_work));
    send_error(
        live,
        AgentError::Config(format!("{why}, so the work a restart cut off was ended")),
    );
    saved
}

/// Runs once, when a root's loop starts: each Subagent whose Assignment is still open is started
/// on it again, in its own logged Mode. One whose Mode is gone settles Interrupted.
pub(super) fn continue_subagents<P>(role: &mut LoopRole, live: &LiveSession, state: &LoopState<P>) {
    let Some(children) = role.root_subagents_mut() else {
        return;
    };
    let session = live.session();
    let open = session
        .live()
        .children()
        .iter()
        .map(|(_, child)| child)
        .filter(|child| child.delegation().is_some_and(|run| !run.is_settled()));
    for child in open {
        let context = child
            .logged_mode()
            .and_then(|mode| state.choice.mode_named(mode))
            .map(|mode| {
                launch_context(
                    state.choice.settings(),
                    mode,
                    &state.env,
                    state.mcp.registry(),
                )
            });
        // A held root, or one not in its own Mode, keeps these results for the user's message.
        let results_wait = session.continuation().holds()
            || session.logged_mode() != Some(state.choice.mode().id());
        children.resume(child.clone(), context, results_wait);
    }
}

/// Runs once, when the loop starts. Without an open turn it does nothing.
pub(super) fn continue_cut_off_turn<P>(
    role: &mut LoopRole,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
) {
    if !live.session().has_active_assistant_turn() {
        return;
    }
    // A result still waiting arrived during this turn. Its wake signal was only in memory.
    if let Some(children) = role.root_subagents_mut()
        && has_waking_result(live.session())
    {
        children.raise_wake();
    }
    // Recovery leaves an open call unprepared; one that holds a gate request is not ours to admit.
    let pending: Vec<ToolItem> = turn_calls(live.session())
        .filter(|call| call.status() == ToolItemStatus::Pending)
        .filter(|call| call.canonical_arguments().is_none())
        .cloned()
        .collect();
    if pending.is_empty() {
        if ends_in_a_cut_off_call(live.session()) {
            // The restart ended a call, so this is a tool boundary: what waits goes with the call
            // that tells the model.
            state.work.after_tool_response(live);
        } else {
            state.work.continue_turn(live.session());
        }
        return;
    }
    let registry = state.mcp.registry();
    let allowed = registry
        .eligible_definitions(state.choice.mode().id())
        .map(|definition| definition.name.clone())
        .collect();
    let mut calls = ToolCallAssembly::new(
        Arc::clone(registry),
        allowed,
        state.env.tool_limits.clone(),
        turn_calls(live.session()).count(),
    );
    let refused: Vec<String> = live.change(|draft| {
        pending
            .iter()
            .filter_map(|call| calls.readmit(draft, call).err())
            .collect()
    });
    for error in refused {
        send_error(live, AgentError::Other(error));
    }
    for invocation in calls.take_admissible() {
        state.work.admit(invocation);
    }
    // The call keeps them, as after a stream: a `subagent start` reads its call id from there.
    state.call.hold_readmitted(calls);
    // Calls that all settled at once leave no scheduler event to move the turn on.
    state.work.after_tool_response(live);
}

/// Whether a restart ended a call made since the model's last text. An earlier one has already
/// been told to the model, so it is no tool boundary now.
fn ends_in_a_cut_off_call(session: &Session) -> bool {
    let turns = session.turns().iter().rev();
    turns
        .filter_map(|turn| turn.as_assistant())
        .take(1)
        .flat_map(|turn| turn.items().iter().rev())
        .take_while(|item| !matches!(***item, Item::Response(_)))
        .any(|item| {
            matches!(&**item, Item::Tool(tool)
                if matches!(tool.result(), Some(ToolResult::InterruptedByRestart)))
        })
}

/// The provider tool calls of the latest Assistant Turn, in call order.
pub(super) fn turn_calls(session: &Session) -> impl Iterator<Item = &ToolItem> {
    session
        .turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .into_iter()
        .flat_map(|turn| turn.items().iter())
        .filter_map(|item| match &**item {
            Item::Tool(tool) if tool.provider_item_id().is_some() => Some(tool),
            Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
        })
}

/// Whether a Delegated Result that starts a call by itself is waiting for one.
fn has_waking_result(session: &Session) -> bool {
    session.turns().iter().any(|turn| match &**turn {
        Turn::DelegatedResult(result) => {
            let attribution = result.attribution();
            attribution.delivery == ResultDeliveryState::Pending
                && attribution.outcome.delivers_without_prompt()
        }
        Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
    })
}
