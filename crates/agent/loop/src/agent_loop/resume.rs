//! Takes up the turn a stop of Miso cut off. Recovery has left it awaiting its tools; the calls
//! it left open go through the registry, scheduler and gate again, so that nothing runs on an
//! approval given before the restart.

use super::tool_call_assembly::ToolCallAssembly;
use super::{LoopRole, LoopState, plan, send_error};
use miso_core::prompt::PromptModeRegistry;
use miso_core::protocol::AgentError;
use miso_core::tool::ToolResult;
use miso_core::types::{
    Item, ResultDeliveryState, Session, ToolItem, ToolItemStatus, Turn, TurnStatus,
};
use miso_session::LiveSession;
use std::sync::Arc;

/// The Mode a root starts in: the logged one while cut-off work or a question waits on it, else
/// `saved`, the Saved Default. Work whose logged Mode no longer exists is ended, since another
/// Mode may offer it tools it was not to have.
pub(super) fn opening_mode(
    live: &mut LiveSession,
    modes: &PromptModeRegistry,
    saved: String,
) -> String {
    let Some(logged) = live.session().mode_to_continue().map(str::to_owned) else {
        return saved;
    };
    if modes.get(&logged).is_some() {
        return logged;
    }
    live.change(|draft| draft.apply_certain_decider(Session::abandon_cut_off_work));
    send_error(
        live,
        AgentError::Config(format!(
            "Mode '{logged}' no longer exists, so the work a restart cut off was ended"
        )),
    );
    saved
}

/// Runs once, when the loop starts. Without a turn awaiting its tools it does nothing.
pub(super) fn continue_cut_off_turn<P>(
    role: &mut LoopRole,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
) -> Result<(), AgentError> {
    let awaiting = live
        .session()
        .turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .is_some_and(|turn| turn.status() == TurnStatus::AwaitingToolResponse);
    if !awaiting {
        return Ok(());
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
        return Ok(());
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
    let refused = live.change(|draft| {
        Ok::<_, AgentError>(
            pending
                .iter()
                .filter_map(|call| calls.readmit(draft, call).err())
                .collect::<Vec<_>>(),
        )
    })?;
    for error in refused {
        send_error(live, AgentError::Other(error));
    }
    plan::drain(live, &mut state.choice, &mut calls, &state.scope.env)?;
    for invocation in calls.take_admissible() {
        state.work.admit(invocation);
    }
    // The call keeps them, as after a stream: a `subagent start` reads its call id from there.
    state.call.resume(calls);
    // Calls that all settled at once leave no scheduler event to move the turn on.
    state.work.after_tool_response(live);
    Ok(())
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
