//! Composer Submission: resolves one raw submission, records its answer where the UI reads it,
//! and accepts ordinary input as a Pending User Turn.

use super::LoopEnv;
use super::active_choice::ActiveChoice;
use super::provider_call::ProviderCall;
use super::work::Work;
use crate::agent::command::submission::{ResolvedSubmission, resolve_submission};
use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::parse_file_references_with_catalog;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{AcceptedSubmission, AgentError, Builtin, SubmissionId};
use crate::agent::types::{Session, SessionKind, TurnId, UserItem, UserMessage, UserTurnStatus};

/// Whether a turn is in progress, as the calling phase knows it. Background
/// children do not count: they never hold the loop's provider.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnActivity {
    Idle,
    Running,
}

impl TurnActivity {
    /// Running while a provider stream, tool, approval, question or file-reference
    /// read belongs to the current turn. A drained call phase left behind by a
    /// finished stream is not activity: the open turn and the scheduler say so.
    pub(super) fn of(session: &Session, work: &Work, call: &ProviderCall) -> Self {
        if work.is_idle()
            && !work.is_materializing()
            && !session.has_active_assistant_turn()
            && !call.is_streaming()
        {
            Self::Idle
        } else {
            Self::Running
        }
    }
}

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
        live.update(|session| session.live_mut().clear_submit_outcome());
    }
    match resolve_submission(text, env.skills) {
        Err(error) => record_submission(live, submission_id, Err(error.into())),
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
            choice.choose_provider(live, submission_id, activity);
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

/// Records the answer to a submission where the UI reads it.
pub(super) fn record_submission(
    live: &mut LiveSession,
    submission_id: SubmissionId,
    result: Result<AcceptedSubmission, AgentError>,
) {
    live.update(|session| session.live_mut().set_submission(submission_id, result));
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
            live.update(|session| session.live_mut().put_child(record.session));
        }
    }
    work.resync(live.session());
    let Some(turn_id) = live.session().pending_user_turn_id() else {
        return Ok(());
    };
    live.update(|session| session.reopen_accumulation(turn_id));
    let prepare = live.session().user_turn(turn_id).is_some_and(|user| {
        user.items()
            .iter()
            .any(|item| needs_preparation(item, catalog))
    });
    work.prepare_user_turn(env, live, turn_id, prepare)
}

pub(super) fn append_pending_user_turn(
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    message: UserMessage,
) -> Result<TurnId, AgentError> {
    let turn_id = if let Some(turn_id) = session.open_accumulation_turn_id() {
        let invalidates_ready = message_needs_preparation(&message, catalog)
            && session
                .user_turn(turn_id)
                .is_some_and(|user| user.status() == UserTurnStatus::Ready);
        session.append_to_user_turn(turn_id, message)?;
        if invalidates_ready {
            session.start_user_turn_materialization(turn_id)?;
        }
        turn_id
    } else {
        session.create_pending_user_turn(message)?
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
    let mut candidate = live.session().clone();
    let turn_id = append_pending_user_turn(catalog, &mut candidate, message)?;
    live.update(|session| *session = candidate);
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
