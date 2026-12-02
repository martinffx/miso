//! Composer Submission: resolves one raw submission, records its answer where the UI reads it,
//! and accepts ordinary input as a Pending User Turn.

use super::active_choice::ActiveChoice;
use super::work::Work;
use super::{LoopEnv, TurnActivity, record_submission};
use crate::agent::command::submission::{ResolvedSubmission, resolve_submission};
use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::parse_file_references_with_catalog;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{AcceptedSubmission, AgentError, Builtin, SubmissionId, UiPicker};
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{SessionKind, TurnId, UserItem, UserMessage, UserTurnStatus};

/// What the calling phase does after one raw submission was handled.
pub(super) enum SubmissionStep {
    /// Accepted or rejected, including relayed pickers and `/quit`; the phase carries on.
    Handled,
    /// `/clear`: the phase replaces the Session, then acknowledges the submission.
    NewSession,
}

/// Resolves one raw Composer submission exactly once. Failures never mutate the
/// Session; ordinary input and Skill requests are accepted as a Pending User Turn.
/// Pickers and `/quit` are acknowledged here: the UI exits on the `/quit`
/// acknowledgement and the parent then sends `Command::Shutdown`.
pub(super) async fn handle_submission<P>(
    env: LoopEnv<'_>,
    choice: &ActiveChoice<P>,
    live: &mut LiveSession,
    work: &mut Work,
    submission_id: SubmissionId,
    text: &str,
    activity: TurnActivity,
) -> Result<SubmissionStep, AgentError> {
    let previous = live.session().live();
    if previous.error().is_some()
        || !previous.preparation_failures().is_empty()
        || !previous.prompt_failures().is_empty()
    {
        live.change(|draft| draft.live_mut().clear_submit_outcome());
    }
    match resolve_submission(text, env.skills) {
        Err(error) => {
            live.record_rejection(error.clone());
            record_submission(live, submission_id, Err(error.into()));
        }
        Ok(ResolvedSubmission::UserInput(message)) => {
            accept_user_message(env, live, work, submission_id, message).await?;
        }
        Ok(ResolvedSubmission::Builtin(Builtin::NewSession)) => {
            return Ok(SubmissionStep::NewSession);
        }
        Ok(ResolvedSubmission::Builtin(Builtin::OpenConfig(_))) => {
            let current = live.session().settings().model.provider();
            let entries = choice.provider_entries(current).unwrap_or_default();
            record_submission(
                live,
                submission_id,
                Ok(AcceptedSubmission::Builtin(Builtin::OpenConfig(entries))),
            );
        }
        Ok(ResolvedSubmission::Builtin(Builtin::ChooseProvider)) => {
            let current = live.session().settings().model.provider();
            let picker = choice
                .choose_provider(current, activity)
                .map(|entries| {
                    AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Providers(entries)))
                })
                .map_err(|rejection| {
                    let error = AgentError::Other(rejection.to_string());
                    live.record_rejection(rejection);
                    error
                });
            record_submission(live, submission_id, picker);
        }
        Ok(ResolvedSubmission::Builtin(command)) => {
            record_submission(
                live,
                submission_id,
                Ok(AcceptedSubmission::Builtin(command)),
            );
        }
    }
    Ok(SubmissionStep::Handled)
}

// Recovered Pending input has never been submitted, so it can still accumulate
// input while preparation runs. Ready snapshots from earlier submissions stay closed.
pub(super) async fn prepare_activated_session(
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    work: &mut Work,
) -> Result<(), AgentError> {
    let LoopEnv { catalog, .. } = env;
    if matches!(live.session().kind(), SessionKind::Root { .. })
        && !live.session().turns().is_empty()
    {
        for record in live
            .store()
            .children(live.session().id())
            .map_err(|error| AgentError::Other(error.to_string()))?
        {
            live.change(|draft| draft.live_mut().put_child(record.session));
        }
    }
    work.resync(live.session());
    let Some(turn_id) = live.session().pending_user_turn_id() else {
        return Ok(());
    };
    live.change(|draft| draft.apply_certain_decider(|s| s.reopen_accumulation(turn_id)));
    let prepare = live.session().user_turn(turn_id).is_some_and(|user| {
        user.items()
            .iter()
            .any(|item| needs_preparation(item, catalog))
    });
    work.prepare_user_turn(env, live, turn_id, prepare)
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
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    work: &mut Work,
    submission_id: SubmissionId,
    message: UserMessage,
) -> Result<(), AgentError> {
    let LoopEnv { catalog, .. } = env;
    if !crate::input_limits::input_fits(&message.content) {
        record_submission(
            live,
            submission_id,
            Err(AgentError::Other(
                crate::input_limits::INPUT_LIMIT_ERROR.into(),
            )),
        );
        return Ok(());
    }
    let mut draft = live.draft();
    let turn_id = append_pending_user_turn(catalog, &mut draft, message)?;
    live.commit_or_report(draft);
    record_submission(live, submission_id, Ok(AcceptedSubmission::UserTurn));

    let prepare = live
        .session()
        .user_turn(turn_id)
        .map(|user| {
            user.items()
                .last()
                .is_some_and(|item| needs_preparation(item, catalog))
        })
        .ok_or_else(|| AgentError::Other("accepted user turn is missing".to_string()))?;
    work.prepare_user_turn(env, live, turn_id, prepare)
}

/// Whether a User Item carries a Skill request or a File Reference to load before inference.
fn needs_preparation(item: &UserItem, catalog: Option<&AgentCatalog>) -> bool {
    item.skill_request().is_some()
        || !parse_file_references_with_catalog(item.text(), catalog).is_empty()
}

/// The same check for a message not yet appended to a turn.
fn message_needs_preparation(message: &UserMessage, catalog: Option<&AgentCatalog>) -> bool {
    message.skill_request.is_some()
        || !parse_file_references_with_catalog(&message.content, catalog).is_empty()
}
