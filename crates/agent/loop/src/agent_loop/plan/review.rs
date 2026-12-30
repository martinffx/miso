use super::*;
use crate::command::BuildStart;
use miso_core::types::event::Rejection;
use miso_core::types::{ApprovedPlan, BuildContext, PlanDecision, PlanReview};
use uuid::Uuid;

pub(super) fn snapshot(
    live: &LiveSession,
    id: ItemId,
    env: &ClientEnv,
    supported: bool,
    unreadable: fn(io::Error) -> ToolError,
) -> Result<PlanReview, ToolError> {
    if !supported {
        return Err(ToolError::failure(
            "unsupported",
            "Attach a terminal that supports plan review and retry.",
        ));
    }
    let home = home_of(env).ok_or_else(no_home)?;
    let files = live.store().plan_file(&home).map_err(unreadable)?;
    let name = live
        .session()
        .active_plan()
        .ok_or_else(|| ToolError::failure("plan_file", "Write a draft first"))?
        .filename();
    Ok(PlanReview {
        tool_item_id: id,
        review_id: Uuid::new_v4(),
        path: files.path(name).map_err(unreadable)?.display().to_string(),
        markdown: files.read(name).map_err(unreadable)?,
    })
}

pub(in crate::agent_loop) enum Response {
    Resume,
    Stop,
    /// Neither resume nor stop: the loop has nothing to do.
    Wait,
    Fresh(Box<BuildStart>),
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
        live.record_rejection(Rejection::NotWaiting);
        return Ok(Response::Wait);
    };
    let id = review.tool_item_id;
    match decision {
        PlanDecision::Revise(feedback) => {
            let feedback = PlanDecision::revision_result(feedback.as_str());
            let result = ToolResult::from_execution(Ok(feedback.into()), false);
            live.change(|draft| draft.apply_decider(|s| s.settle_provider_tool(id, result)))?;
        }
        PlanDecision::Approve { context, note } => {
            let current = match snapshot(live, id, env, choice.supports_review(), draft_error) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let result = ToolResult::from_execution(Err(error), false);
                    live.change(|draft| {
                        draft.apply_decider(|s| s.settle_provider_tool(id, result))
                    })?;
                    return Ok(Response::Resume);
                }
            };
            if current.path != review.path || current.markdown != review.markdown {
                // A failed request writes none of its own events, so the new review is
                // published outside it.
                let request = live.suspend_request();
                live.change(|draft| draft.apply_decider(|s| s.request_plan_review(current)))?;
                live.resume_request(request);
                live.fail_request("The plan changed on disk. Read it again before deciding.");
                return Ok(Response::Wait);
            }
            let approved = ApprovedPlan {
                path: current.path,
                markdown: current.markdown,
                note,
            };
            if context == BuildContext::Clear {
                return Ok(Response::Fresh(Box::new(BuildStart {
                    plan: approved,
                    yolo: live.session().yolo(),
                    auto_approval: live.session().auto_approval(),
                })));
            }
            if choice.set_mode("code", live) != Change::Applied {
                return Ok(Response::Wait);
            }
            let result = ToolResult::from_execution(Ok(approved.into_output()), false);
            live.change(|draft| {
                draft.apply_decider(|s| s.settle_provider_tool(id, result))?;
                draft.apply_certain_decider(|s| s.set_active_plan(None));
                Ok::<_, AgentError>(())
            })?;
        }
        PlanDecision::Dismiss => return Ok(Response::Stop),
        PlanDecision::Refresh => {
            // The reason goes to the person, so it carries no next step for the model.
            let unreadable = |error| {
                ToolError::failure("plan_file", format!("Could not read the plan: {error}"))
            };
            match snapshot(live, id, env, choice.supports_review(), unreadable) {
                Ok(current) => {
                    live.change(|draft| draft.apply_decider(|s| s.request_plan_review(current)))?;
                }
                Err(ToolError::Failure { message, .. }) => live.fail_request(message),
                Err(error) => live.fail_request(error.to_string()),
            }
            return Ok(Response::Wait);
        }
    }
    Ok(Response::Resume)
}
