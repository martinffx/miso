use super::{ActiveChoice, Change};
use miso_core::config::home_of;
use miso_core::project::ClientEnv;
use miso_core::protocol::AgentError;
use miso_core::tool::{GateRequest, ToolError, ToolResult};
use miso_core::types::ActivePlan;
use miso_core::types::ItemId;
use miso_session::{LiveSession, PlanFile};
use miso_tools::PlanAction;
use std::io;
mod build;
pub(super) mod review;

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
            "A plan review is already waiting",
        ))
    } else {
        action
    };
    if choice.mode().id() == "plan" && matches!(action, Ok(PlanAction::RequestApproval {})) {
        match review::snapshot(live, id, env, choice.supports_review()) {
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
    let reading = matches!(action, Ok(PlanAction::Read {}));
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
        (
            "plan",
            action @ (PlanAction::Start { .. } | PlanAction::Read {} | PlanAction::Update { .. }),
        ) => {
            let home = home_of(env).ok_or_else(|| {
                ToolError::failure("unavailable", "No home directory for plan files")
            })?;
            let files = live.store().plan_file(&home).map_err(file_error)?;
            draft_action(live, &files, action)
                .map(Into::into)
                .map_err(file_error)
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
    let check_size = reading && result.is_ok();
    let mut draft = live.draft();
    draft.apply_decider(|s| {
        s.settle_provider_tool(id, ToolResult::from_execution(result, started))
    })?;
    if check_size && !fits_transport(draft.session(), PlanFile::MAX_BYTES) {
        let error = ToolError::failure("plan_too_large", "Shorten the plan before reading it.");
        draft = live.draft();
        draft.apply_decider(|s| {
            s.settle_provider_tool(id, ToolResult::from_execution(Err(error), started))
        })?;
    }
    live.commit_or_report(draft);
    Ok(())
}

// Count the escaped Session without allocating a second copy of the encoded draft.
// Leave room for the JSON-RPC envelope on reconnect.
fn fits_transport(session: &(impl serde::Serialize + ?Sized), limit: usize) -> bool {
    struct Budget(usize);
    impl io::Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| io::Error::other("plan too large"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(limit.saturating_sub(1024)), session).is_ok()
}

fn file_error(error: io::Error) -> ToolError {
    ToolError::failure("plan_file", error.to_string())
}

fn draft_action(
    live: &mut LiveSession,
    files: &PlanFile,
    action: PlanAction,
) -> io::Result<String> {
    if let PlanAction::Start { topic, markdown } = action {
        let name = files.start(&topic, &markdown)?;
        let plan = ActivePlan::try_from(name).map_err(io::Error::other)?;
        let path = files.path(plan.filename())?;
        live.change(|draft| draft.apply_certain_decider(|s| s.set_active_plan(Some(plan))));
        return Ok(path.display().to_string());
    }
    let name = live
        .session()
        .active_plan()
        .ok_or_else(|| io::Error::other("No active plan. Start a draft first."))?
        .filename();
    let path = files.path(name)?;
    match action {
        PlanAction::Read {} => Ok(format!("{}\n{}", path.display(), files.read(name)?)),
        PlanAction::Update { markdown } => {
            files.update(name, &markdown)?;
            Ok(path.display().to_string())
        }
        _ => unreachable!("only draft actions access plan files"),
    }
}

#[cfg(test)]
mod tests;
