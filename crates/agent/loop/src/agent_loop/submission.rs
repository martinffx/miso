//! Composer Submission: resolves one raw submission, records its outcome in the request's reply,
//! and accepts ordinary input as a Pending User Turn.

use super::active_choice::ActiveChoice;
use super::work::Work;
use super::{LoopEnv, LoopRole};
use crate::command::submission::{ResolvedSubmission, resolve_submission};
use crate::file_reference::parse_file_references_with_catalog;
use miso_core::definitions::AgentCatalog;
use miso_core::protocol::{AgentError, Builtin, Outcome, SubmissionError, SubmissionId};
use miso_core::todo::TodoStatus;
use miso_core::types::event::{Rejection, SessionDraft};
use miso_core::types::{LiveChange, PipedText, TurnId, UserItem, UserMessage, UserTurnStatus};
use miso_session::LiveSession;
use miso_tools::ToolRegistry;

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
) -> Result<(), AgentError> {
    clear_last_failure(live, submission_id);
    match resolve_submission(text, &env.skills) {
        Err(error) => {
            live.record_rejection(error);
        }
        Ok(ResolvedSubmission::UserInput(message)) => {
            work.note_submission(submission_id);
            accept_user_message(env, registry, live, work, message).await?;
        }
        Ok(ResolvedSubmission::Builtin(Builtin::OpenConfig)) => {
            let current = live.session().settings().model.provider();
            let entries = choice.provider_statuses(current).unwrap_or_default();
            live.record_outcome(Outcome::Config(entries));
        }
        Ok(ResolvedSubmission::Builtin(Builtin::ChooseModel)) => {
            let current = live.session().settings().model.provider();
            let entries = choice.provider_statuses(current).unwrap_or_default();
            live.record_outcome(Outcome::Providers(entries));
        }
        // The Client opens the pure-UI built-ins itself; one that reaches the Agent changes nothing.
        Ok(ResolvedSubmission::Builtin(Builtin::ClientOnly)) => {}
        // The Daemon answers `/clear` by opening a fresh root.
        Ok(ResolvedSubmission::Builtin(Builtin::NewSession)) => {
            live.record_rejection(Rejection::NeedsDaemon("clear".into()));
        }
        Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => live.record_outcome(Outcome::Exit),
    }
    Ok(())
}

/// Resolves a prompt sent with Piped Text, which joins the message unread. A built-in has no use
/// for the text, so it is refused and changes nothing, not even an earlier failure.
pub(super) async fn handle_piped_submission(
    env: &LoopEnv,
    registry: &ToolRegistry,
    live: &mut LiveSession,
    work: &mut Work,
    (submission_id, text, piped): (SubmissionId, &str, PipedText),
) -> Result<(), AgentError> {
    match resolve_submission(text, &env.skills) {
        Ok(ResolvedSubmission::Builtin(_)) | Err(SubmissionError::BuiltinTakesNoArguments(_)) => {
            live.fail_request("a built-in command cannot be sent with piped text");
        }
        Err(error) => {
            clear_last_failure(live, submission_id);
            live.record_rejection(error);
        }
        Ok(ResolvedSubmission::UserInput(mut message)) => {
            clear_last_failure(live, submission_id);
            message.piped = Some(piped);
            work.note_submission(submission_id);
            accept_user_message(env, registry, live, work, message).await?;
        }
    }
    Ok(())
}

/// Drops the error and preparation failures an earlier submission left.
fn clear_last_failure(live: &mut LiveSession, submission_id: SubmissionId) {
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
    work.resync(live.session());
    if let LoopRole::Child(run) = role {
        run.run_start(env, registry, live, work)?;
    }
    for turn_id in live.session().materializing_user_turn_ids() {
        work.prepare_user_turn(env, registry, live, turn_id, true)?;
    }
    if let Some(turn_id) = live.session().pending_user_turn_id() {
        prepare_pending_user_turn(env, registry, live, work, turn_id)?;
    }
    // After a stop or giving up, a queued message waits for a new one. Only at a start, because
    // one queued behind a Cancel is still sent while the loop runs. Last, because preparing a
    // turn re-reads the latch.
    // review-decision: a Pending message that loads files is still sent once they load, though the Session is stopped or given up — this needs a crash between the two batches that accept it, with a turn open whose Mode was removed or never logged (v0.1.0), and only the user's own message goes out. Reconsider if a message can stay Pending in the log for longer.
    if live.session().continuation().holds() {
        work.close();
    }
    Ok(())
}

fn prepare_pending_user_turn(
    env: &LoopEnv,
    registry: &ToolRegistry,
    live: &mut LiveSession,
    work: &mut Work,
    turn_id: TurnId,
) -> Result<(), AgentError> {
    let catalog = env.catalog.as_deref();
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
    if !miso_core::input_limits::input_fits(&message.content) {
        live.record_rejection(Rejection::TooLarge);
        return Ok(());
    }
    let mut draft = live.draft();
    let turn_id = append_pending_user_turn(catalog, &mut draft, message)?;
    clear_finished_checklist(&mut draft)?;
    record_queued_mode(&mut draft);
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

/// Records the Mode in the change that creates a message, so that a crash cannot keep the message
/// without the Mode it was sent in.
pub(super) fn record_queued_mode(draft: &mut SessionDraft) {
    let mode = draft.session().live().mode().to_string();
    draft.apply_certain_decider(|s| s.record_mode(&mode));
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
