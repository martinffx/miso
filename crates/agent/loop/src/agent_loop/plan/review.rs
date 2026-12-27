use super::*;
use miso_core::types::{PlanDecision, PlanReview};
use uuid::Uuid;

pub(super) fn snapshot(
    live: &LiveSession,
    id: ItemId,
    env: &ClientEnv,
    supported: bool,
) -> Result<PlanReview, ToolError> {
    if !supported {
        return Err(ToolError::failure(
            "unsupported",
            "Attach a terminal that supports plan review and retry.",
        ));
    }
    let home = home_of(env)
        .ok_or_else(|| ToolError::failure("unavailable", "No home directory for plan files"))?;
    let files = live.store().plan_file(&home).map_err(file_error)?;
    let name = live
        .session()
        .active_plan()
        .ok_or_else(|| ToolError::failure("plan_file", "Start a draft first"))?
        .filename();
    let review = PlanReview {
        tool_item_id: id,
        review_id: Uuid::new_v4(),
        path: files.path(name).map_err(file_error)?.display().to_string(),
        markdown: files.read(name).map_err(file_error)?,
    };
    // A reconnect sends the entire Session. Account for escaped text, earlier tool
    // arguments and the JSON-RPC envelope before publishing the review.
    if review.markdown.len() >= LINE_BYTES {
        return Err(too_large());
    }
    let mut draft = live.draft();
    draft
        .apply_decider(|s| s.request_plan_review(review.clone()))
        .map_err(|error| ToolError::failure("plan_review", AgentError::from(error).to_string()))?;
    if !serde_json::to_vec(draft.session()).is_ok_and(|bytes| bytes.len() < LINE_BYTES - 1024) {
        return Err(too_large());
    }
    Ok(review)
}

// miso-client owns the wire limit and is a dev dependency of the Agent.
const LINE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(test)]
const _: () = assert!(LINE_BYTES == miso_client::MAX_LINE_BYTES);

fn too_large() -> ToolError {
    ToolError::failure(
        "plan_too_large",
        "Shorten the plan before requesting review.",
    )
}

pub(in crate::agent_loop) enum Response {
    Resume,
    Stop,
    Rejected,
}

pub(in crate::agent_loop) fn answer<P>(
    live: &mut LiveSession,
    choice: &mut ActiveChoice<P>,
    env: &ClientEnv,
    session_id: Uuid,
    review_id: Uuid,
    decision: PlanDecision,
) -> Result<Response, AgentError> {
    let Some(review) = live
        .session()
        .plan_review()
        .filter(|r| r.review_id == review_id && live.session().id() == session_id)
    else {
        live.record_rejection(miso_core::types::event::Rejection::NotWaiting);
        return Ok(Response::Rejected);
    };
    let id = review.tool_item_id;
    match decision {
        PlanDecision::Feedback(text) if !text.trim().is_empty() => {
            let result =
                ToolResult::from_execution(Ok(format!("Plan feedback: {text}").into()), false);
            live.change(|draft| draft.apply_decider(|s| s.settle_provider_tool(id, result)))?;
        }
        PlanDecision::BuildHere | PlanDecision::BuildFresh => {
            let current = match snapshot(live, id, env, choice.supports_review()) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    super::super::send_error(live, AgentError::Other(error.to_string()));
                    live.record_rejection(miso_core::types::event::Rejection::NotWaiting);
                    return Ok(Response::Rejected);
                }
            };
            let approved = match super::build::ApprovedPlan::verified(current, review) {
                Ok(approved) => approved,
                Err(updated) => {
                    live.change(|draft| draft.apply_decider(|s| s.request_plan_review(updated)))?;
                    live.record_rejection(miso_core::types::event::Rejection::NotWaiting);
                    return Ok(Response::Rejected);
                }
            };
            if decision == PlanDecision::BuildFresh {
                live.record_rejection(miso_core::types::event::Rejection::NotWaiting);
                return Ok(Response::Rejected);
            }
            if choice.set_mode("code", live) != Change::Applied {
                return Ok(Response::Rejected);
            }
            let result = ToolResult::from_execution(Ok(approved.instruction().into()), false);
            live.change(|draft| {
                draft.apply_decider(|s| s.settle_provider_tool(id, result))?;
                draft.apply_certain_decider(|s| s.set_active_plan(None));
                Ok::<_, AgentError>(())
            })?;
        }
        PlanDecision::Dismiss => return Ok(Response::Stop),
        _ => {
            live.record_rejection(miso_core::types::event::Rejection::NotWaiting);
            return Ok(Response::Rejected);
        }
    }
    Ok(Response::Resume)
}
