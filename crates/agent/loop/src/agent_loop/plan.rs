use super::work::Work;
use super::{ActiveChoice, Change};
use miso_core::config::home_of;
use miso_core::project::ClientEnv;
use miso_core::protocol::AgentError;
use miso_core::tool::{GateRequest, ToolError, ToolResult};
use miso_core::types::ActivePlan;
use miso_core::types::{ItemId, Session, UserTurnStatus};
use miso_session::{LiveSession, PlanEditError, PlanFile};
use miso_tools::PlanAction;
use std::io;
pub(super) mod build;
pub(super) mod review;

/// The result of a `request_approval` whose response ends while the user's messages wait.
const MESSAGES_FIRST: &str = "The user sent a message, which comes next. No review was shown. \
Answer it, update the draft if needed, then call request_approval again.";

/// At the end of a response, the point where its review is presented: a message waiting then
/// goes to the model first, and no review opens.
pub(super) fn messages_go_first(live: &mut LiveSession, work: &mut Work) -> Result<(), AgentError> {
    let session = live.session();
    if let Some(review) = session.pending_plan_review()
        && message_waits(session)
    {
        let id = review.tool_item_id;
        let result = ToolResult::from_execution(Ok(MESSAGES_FIRST.into()), false);
        live.change(|draft| draft.apply_decider(|s| s.settle_provider_tool(id, result)))?;
        work.answer_messages_first();
    }
    Ok(())
}

/// A message the user sent that has not gone to the model. A running `!` command's turn is
/// Materializing too, but holds no message.
fn message_waits(session: &Session) -> bool {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .any(|user| {
            matches!(
                user.status(),
                UserTurnStatus::Pending | UserTurnStatus::Ready
            ) || user.is_reading_files()
        })
}

/// Apply the actions in provider start order, checking the live Mode after every change.
pub(super) fn drain<P>(
    live: &mut LiveSession,
    choice: &mut ActiveChoice<P>,
    calls: &mut super::tool_call_assembly::ToolCallAssembly,
    env: &ClientEnv,
) -> Result<(), AgentError> {
    while let Some(id) = calls.next_plan(live.session()) {
        let item = live
            .session()
            .provider_tool_item(id)
            .expect("pending plan item");
        let action = PlanAction::parse(item.input());
        handle(live, choice, id, action, env)?;
    }
    Ok(())
}

fn handle<P>(
    live: &mut LiveSession,
    choice: &mut ActiveChoice<P>,
    id: ItemId,
    action: Result<PlanAction, ToolError>,
    env: &ClientEnv,
) -> Result<(), AgentError> {
    let action = if choice.mode().id() == "plan" && live.session().pending_plan_review().is_some() {
        Err(ToolError::failure(
            "review_pending",
            "This response already asked for approval, so this call did nothing.",
        ))
    } else {
        action
    };
    if choice.mode().id() == "plan" && matches!(action, Ok(PlanAction::RequestApproval {})) {
        match review::snapshot(live, id, env, choice.supports_review(), draft_error) {
            Ok(review) => {
                live.change(|draft| draft.apply_decider(|s| s.request_plan_review(review)))?;
                return Ok(());
            }
            Err(error) => {
                return live
                    .change(|draft| {
                        draft.apply_decider(|s| {
                            s.settle_provider_tool(
                                id,
                                ToolResult::from_execution(Err(error), false),
                            )
                        })
                    })
                    .map_err(Into::into);
            }
        }
    }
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
                Ok("Entered Plan Mode. Write a draft or read the active plan.".into())
            } else {
                Err(ToolError::failure(
                    "unavailable",
                    "Plan Mode is unavailable. Tell the user and continue without a plan.",
                ))
            }
        }
        ("plan", PlanAction::Enter {}) => Err(ToolError::failure(
            "wrong_mode",
            "Already in Plan Mode. Write or read the draft.",
        )),
        ("plan", PlanAction::Write { topic, markdown }) => {
            write(live, &plan_files(live, env)?, &topic, &markdown).map(Into::into)
        }
        (
            "plan",
            PlanAction::Edit {
                old_string,
                new_string,
                replace_all,
            },
        ) => {
            let files = plan_files(live, env)?;
            let name = active_draft(live)?;
            files
                .edit(name, &old_string, &new_string, replace_all)
                .map_err(edit_error)?;
            draft_path(&files, name).map(Into::into)
        }
        ("plan", PlanAction::Read {}) => {
            let files = plan_files(live, env)?;
            let name = active_draft(live)?;
            let text = files.read(name).map_err(draft_error)?;
            let path = draft_path(&files, name)?;
            Ok(format!("{path}\n{text}").into())
        }
        ("plan", _) => Err(ToolError::failure(
            "unavailable",
            "This plan action is unavailable. Use write, edit, read or request_approval.",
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

fn file_error(error: io::Error) -> ToolError {
    let mut message = error.to_string();
    // The size limit's message already names its next step.
    if error.kind() != io::ErrorKind::FileTooLarge {
        message.push_str(". Ask the user to fix the plan file or its directory, then try again.");
    }
    ToolError::failure("plan_file", message)
}

/// A failure to reach the active draft, which `write` replaces if it is missing.
fn draft_error(error: io::Error) -> ToolError {
    if error.kind() == io::ErrorKind::NotFound {
        let message = format!("{error}. Use write to create a new draft.");
        return ToolError::failure("plan_file", message);
    }
    file_error(error)
}

fn no_home() -> ToolError {
    ToolError::failure(
        "unavailable",
        "No home directory for plan files. Start Miso with HOME set, then try again.",
    )
}

fn edit_error(error: PlanEditError) -> ToolError {
    match error {
        PlanEditError::Io(error) => draft_error(error),
        error @ PlanEditError::Text(_) => ToolError::failure("plan_file", error.to_string()),
    }
}

fn plan_files(live: &LiveSession, env: &ClientEnv) -> Result<PlanFile, ToolError> {
    let home = home_of(env).ok_or_else(no_home)?;
    live.store().plan_file(&home).map_err(file_error)
}

fn active_draft(live: &LiveSession) -> Result<&str, ToolError> {
    live.session()
        .active_plan()
        .map(ActivePlan::filename)
        .ok_or_else(|| ToolError::failure("plan_file", "No active plan. Write a draft first."))
}

fn draft_path(files: &PlanFile, name: &str) -> Result<String, ToolError> {
    let path = files.path(name).map_err(file_error)?;
    Ok(path.display().to_string())
}

/// Replace the active draft, or create one if there is none or its file is missing.
fn write(
    live: &mut LiveSession,
    files: &PlanFile,
    topic: &str,
    markdown: &str,
) -> Result<String, ToolError> {
    if let Some(plan) = live.session().active_plan() {
        match files.update(plan.filename(), markdown) {
            Ok(()) => return draft_path(files, plan.filename()),
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(file_error(error));
            }
            Err(_) => {}
        }
    }
    let name = files.start(topic, markdown).map_err(file_error)?;
    let plan = ActivePlan::try_from(name).map_err(|error| file_error(io::Error::other(error)))?;
    let path = draft_path(files, plan.filename())?;
    live.change(|draft| draft.apply_certain_decider(|s| s.set_active_plan(Some(plan))));
    Ok(path)
}

#[cfg(test)]
mod tests;
