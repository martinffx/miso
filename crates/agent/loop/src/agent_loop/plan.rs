use super::{ActiveChoice, Change};
use miso_core::protocol::AgentError;
use miso_core::tool::{GateRequest, ToolError, ToolResult};
use miso_core::types::ItemId;
use miso_session::LiveSession;
use miso_tools::PlanAction;

/// Apply the actions in provider start order, checking the live Mode after every change.
pub(super) fn drain<P>(
    live: &mut LiveSession,
    choice: &mut ActiveChoice<P>,
    calls: &mut super::tool_call_assembly::ToolCallAssembly,
) -> Result<(), AgentError> {
    while let Some(id) = calls.next_plan(live.session()) {
        let item = live
            .session()
            .provider_tool_item(id)
            .expect("pending plan item");
        let action = PlanAction::parse(item.input());
        handle(live, choice, id, action)?;
    }
    Ok(())
}

fn handle<P>(
    live: &mut LiveSession,
    choice: &mut ActiveChoice<P>,
    id: ItemId,
    action: Result<PlanAction, ToolError>,
) -> Result<(), AgentError> {
    let started = action.is_ok();
    if let Ok(action) = &action {
        let request =
            GateRequest::new(serde_json::to_value(action).expect("plan actions contain only text"));
        live.change(|draft| {
            draft.apply_decider(|s| s.prepare_provider_tool(id, request))?;
            draft.apply_decider(|s| s.start_provider_tool_item(id))
        })?;
    }
    let result = action.and_then(|action| match (choice.mode().id(), action) {
        ("code", PlanAction::Enter {}) => {
            if choice.set_mode("plan", live) == Change::Applied {
                Ok("Entered Plan Mode. Start a draft or read the active plan.".into())
            } else {
                Err(ToolError::failure(
                    "unavailable",
                    "Plan Mode is unavailable",
                ))
            }
        }
        ("plan", PlanAction::Enter {}) => {
            Err(ToolError::failure("wrong_mode", "Already in Plan Mode"))
        }
        ("plan", _) => Err(ToolError::failure(
            "unavailable",
            "This plan action is unavailable",
        )),
        _ => Err(ToolError::failure(
            "wrong_mode",
            "Only enter is available in Code Mode. Other actions require Plan Mode.",
        )),
    });
    live.change(|draft| {
        draft.apply_decider(|s| {
            s.settle_provider_tool(id, ToolResult::from_execution(result, started))
        })
    })?;
    Ok(())
}
