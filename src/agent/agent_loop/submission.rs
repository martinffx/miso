//! Composer Submission: resolves one raw submission, records its outcome in the request's reply,
//! and accepts ordinary input as a Pending User Turn.

use super::active_choice::ActiveChoice;
use super::work::Work;
use super::{LoopEnv, LoopRole, TurnActivity};
use crate::agent::command::submission::{ResolvedSubmission, resolve_submission};
use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::parse_file_references_with_catalog;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{AgentError, Builtin, Outcome, SubmissionId};
use crate::agent::todo::TodoStatus;
use crate::agent::types::event::{Rejection, SessionDraft};
use crate::agent::types::{LiveChange, TurnId, UserItem, UserMessage, UserTurnStatus};
use crate::tool::ToolRegistry;

/// What the calling phase does after one raw submission was handled.
pub(super) enum SubmissionStep {
    /// Accepted or rejected, including `/quit`; the phase carries on.
    Handled,
    /// `/clear`: the phase replaces the Session, then records the outcome.
    NewSession,
}

/// Resolves one raw Composer submission exactly once. Failures never mutate the
/// Session; ordinary input and Skill requests are accepted as a Pending User Turn.
/// `/quit` is acknowledged here: the UI exits on the `/quit`
/// acknowledgement and the parent then sends `Command::Shutdown`.
pub(super) async fn handle_submission<P>(
    env: &LoopEnv,
    registry: &ToolRegistry,
    choice: &ActiveChoice<P>,
    live: &mut LiveSession,
    work: &mut Work,
    (submission_id, text): (SubmissionId, &str),
    activity: TurnActivity,
) -> Result<SubmissionStep, AgentError> {
    let previous = live.session().live();
    if previous.error().is_some() || !previous.preparation_failures().is_empty() {
        live.change(|draft| {
            draft.emit(LiveChange::Error(None));
            draft.emit(LiveChange::PreparationFailed {
                submission_id,
                failures: Vec::new(),
            });
        });
    }
    match resolve_submission(text, &env.skills) {
        Err(error) => {
            live.record_rejection(error);
        }
        Ok(ResolvedSubmission::UserInput(message)) => {
            work.note_submission(submission_id);
            accept_user_message(env, registry, live, work, message).await?;
        }
        Ok(ResolvedSubmission::Builtin(Builtin::NewSession)) => {
            return Ok(SubmissionStep::NewSession);
        }
        Ok(ResolvedSubmission::Builtin(Builtin::OpenConfig)) => {
            let current = live.session().settings().model.provider();
            let entries = choice.provider_statuses(current).unwrap_or_default();
            live.record_outcome(Outcome::Config(entries));
        }
        Ok(ResolvedSubmission::Builtin(Builtin::ChooseProvider)) => {
            let current = live.session().settings().model.provider();
            match choice.choose_provider(current, activity) {
                Ok(entries) => live.record_outcome(Outcome::Providers(entries)),
                Err(rejection) => live.record_rejection(rejection),
            }
        }
        // The Client opens these itself; a submission that reaches the Agent changes nothing.
        Ok(ResolvedSubmission::Builtin(Builtin::ClientOnly)) => {}
        Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => live.record_outcome(Outcome::Exit),
    }
    Ok(SubmissionStep::Handled)
}

// Recovered Pending input has never been submitted, so it can still accumulate
// input while preparation runs. Ready snapshots from earlier submissions stay closed. A
// Subagent's restart can open on a Materializing turn that nothing is loading yet; it loads
// now, closed to further input.
pub(super) async fn prepare_activated_session(
    role: &mut LoopRole,
    env: &LoopEnv,
    registry: &ToolRegistry,
    live: &mut LiveSession,
    work: &mut Work,
) -> Result<(), AgentError> {
    let catalog = env.catalog.as_deref();
    work.resync(live.session());
    if let LoopRole::Child(run) = role {
        run.run_start(env, registry, live, work)?;
    }
    let Some(turn_id) = live.session().pending_user_turn_id() else {
        return match live.session().materializing_user_turn_id() {
            Some(turn_id) => work.prepare_user_turn(env, registry, live, turn_id, true),
            None => Ok(()),
        };
    };
    live.change(|draft| draft.apply_certain_decider(|s| s.reopen_accumulation(turn_id)));
    let prepare = live.session().user_turn(turn_id).is_some_and(|user| {
        user.items()
            .iter()
            .any(|item| needs_preparation(item, catalog))
    });
    work.prepare_user_turn(env, registry, live, turn_id, prepare)
}

pub(super) fn append_pending_user_turn(
    catalog: Option<&AgentCatalog>,
    draft: &mut SessionDraft,
    message: UserMessage,
) -> Result<TurnId, AgentError> {
    let session = draft.session();
    let turn_id = if let Some(turn_id) = session.open_accumulation_turn_id() {
        let invalidates_ready = message_needs_preparation(&message, catalog)
            && session
                .user_turn(turn_id)
                .is_some_and(|user| user.status() == UserTurnStatus::Ready);
        draft.apply_decider(|s| s.append_to_user_turn(turn_id, message))?;
        if invalidates_ready {
            draft.apply_decider(|s| s.start_user_turn_materialization(turn_id))?;
        }
        turn_id
    } else {
        draft.apply_decider(|s| s.create_pending_user_turn(message))?
    };
    Ok(turn_id)
}

async fn accept_user_message(
    env: &LoopEnv,
    registry: &ToolRegistry,
    live: &mut LiveSession,
    work: &mut Work,
    message: UserMessage,
) -> Result<(), AgentError> {
    let catalog = env.catalog.as_deref();
    if !crate::input_limits::input_fits(&message.content) {
        live.record_rejection(Rejection::TooLarge);
        return Ok(());
    }
    let mut draft = live.draft();
    let turn_id = append_pending_user_turn(catalog, &mut draft, message)?;
    clear_finished_checklist(&mut draft)?;
    live.commit_or_report(draft);
    live.record_outcome(Outcome::UserTurn);
    // The request ends here, so the Pending User Turn is written and replied first: a rejection
    // decided at once then reaches followers after the lines that restore its text.
    live.finish_request();

    let prepare = live
        .session()
        .user_turn(turn_id)
        .map(|user| {
            user.items()
                .last()
                .is_some_and(|item| needs_preparation(item, catalog))
        })
        .ok_or_else(|| AgentError::Other("accepted user turn is missing".to_string()))?;
    work.prepare_user_turn(env, registry, live, turn_id, prepare)
}

/// A new User Turn replaces a Checklist whose every Todo is Done with an empty one.
pub(super) fn clear_finished_checklist(draft: &mut SessionDraft) -> Result<(), AgentError> {
    let todos = draft.session().todos();
    if !todos.is_empty() && todos.iter().all(|item| item.status == TodoStatus::Done) {
        draft
            .apply_decider(|s| s.replace_todos(Vec::new()))
            .map_err(|err| AgentError::Other(err.to_string()))?;
    }
    Ok(())
}

/// Whether a User Item carries a Skill request or a File Reference to load before inference.
fn needs_preparation(item: &UserItem, catalog: Option<&AgentCatalog>) -> bool {
    item.skill_request().is_some()
        || !parse_file_references_with_catalog(item.text(), catalog).is_empty()
}

/// The same check for a message not yet appended to a turn.
pub(super) fn message_needs_preparation(
    message: &UserMessage,
    catalog: Option<&AgentCatalog>,
) -> bool {
    message.skill_request.is_some()
        || !parse_file_references_with_catalog(&message.content, catalog).is_empty()
}
