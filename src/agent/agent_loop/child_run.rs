//! The run state of a delegated child loop and how it settles.

use super::AutoApproval;
use super::fresh_child_assignment;
use super::provider_call::CallOutcome;
use super::submission::clear_finished_checklist;
use super::work::Work;
use super::{LoopConfig, LoopWiring, run_agent_loop};
use crate::agent::definitions::ChildSettings;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{Action, AgentError, Command, Message};
use crate::agent::shell_permissions::{LoopRules, RememberSink, ShellPermissions};
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{
    InterruptCause, RunOutcome, Session, SessionKind, TurnStatus, UserMessage,
};
use crate::config::ToolLimits;
use crate::model_catalog::ModelCatalog;
use crate::project::ClientEnv;
use crate::prompt::PromptModeRegistry;
use crate::provider::trait_def::Provider;
use crate::tool::SharedAdmission;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Starts one fresh delegated assignment and returns only after its terminal outcome is applied
/// to its Session. The child's record is saved by its Live Session, last when that is dropped.
/// Test support: production goes through `child_task_with_handoff`.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn child_task<P: Provider + Send + Sync + 'static>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    provider: P,
    live: LiveSession,
    settings: ChildSettings,
    limits: ToolLimits,
    admission: SharedAdmission,
    shell_rules: ShellPermissions,
    remember: Option<RememberSink>,
) -> Result<Session, AgentError> {
    child_task_with_handoff(
        command_rx,
        provider,
        live,
        settings,
        limits,
        admission,
        shell_rules,
        ModelCatalog::empty(),
        remember,
        None,
        None,
        ClientEnv::default(),
    )
    .await
}

/// Whether a loop on `session` takes `action` from a Client: a root takes every one, a Subagent
/// only the answers to its calls and a Cancel.
pub(super) fn child_action_allowed(session: &Session, action: &Action) -> bool {
    matches!(session.kind(), SessionKind::Root { .. })
        || matches!(
            action,
            Action::Cancel { .. } | Action::ToolApproval { .. } | Action::ToolResponse { .. }
        )
}

/// Whether a child loop may run on `session`: a fresh Assignment, or an open one that a User Turn
/// is queued in. A settled Assignment has nothing to run.
fn runnable_assignment(session: &Session) -> bool {
    fresh_child_assignment(session)
        || (session.delegation().is_some_and(|d| !d.is_settled())
            && session.has_unanswered_user_turn())
}

/// Queues a message main sent to this Subagent: it joins the User Turn still open to input, or
/// makes one that is Ready. It is plain text, so nothing in it is read as a command or a File
/// Reference. Commit the draft whole: a Pending turn left in the log refuses every later message.
pub(crate) fn queue_message(draft: &mut SessionDraft, message: &Message) -> Result<(), AgentError> {
    let text = UserMessage::new(message.text.clone());
    if let Some(turn_id) = draft.session().open_accumulation_turn_id() {
        draft.apply_decider(|s| s.append_to_user_turn(turn_id, text))?;
    } else {
        let turn_id = draft.apply_decider(|s| s.create_pending_user_turn(text))?;
        draft.apply_decider(|s| s.mark_user_turn_ready(turn_id))?;
    }
    clear_finished_checklist(draft)
}

/// `child_task` with a handoff to the coordinator that launched it: the flag it clears when the
/// loop stops serving, and the reply index it shares for the child's whole life, so a retry
/// through the root is answered before and after exit.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn child_task_with_handoff<P: Provider + Send + Sync + 'static>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    provider: P,
    live: LiveSession,
    settings: ChildSettings,
    limits: ToolLimits,
    admission: SharedAdmission,
    shell_rules: ShellPermissions,
    models: ModelCatalog,
    remember: Option<RememberSink>,
    handoff: Option<crate::agent::subagents::ChildHandoff>,
    auto_approval: Option<AutoApproval<P>>,
    env: ClientEnv,
) -> Result<Session, AgentError> {
    if !runnable_assignment(live.session()) {
        return Err(AgentError::Config(
            "child execution requires an open Assignment: a fresh delegated Session, or one \
             with a User Turn queued"
                .into(),
        ));
    }
    let mode_id = settings.mode.id().to_string();
    run_agent_loop(LoopConfig {
        commands: command_rx,
        provider,
        settings: settings.call_settings,
        live,
        prompt_modes: PromptModeRegistry::with_configured(vec![settings.mode]),
        mode_id,
        instructions: settings.instructions,
        registry: Arc::new(settings.tools),
        limits,
        skills: Arc::default(),
        wiring: LoopWiring {
            admission: Some(admission),
            rules: LoopRules::Child(shell_rules, remember),
            handoff,
            models,
            auto_approval,
            env,
            ..LoopWiring::default()
        },
    })
    .await
}

/// Per-run state that only makes sense for a delegated child loop.
#[derive(Default)]
pub(super) struct ChildRun {
    /// The first provider-stream failure observed this run (stream error, an
    /// unterminated stream, or a tool-call-limit overflow). Recorded here
    /// rather than surfaced immediately so it can still lose to a later loop
    /// or drain error at settlement, which is what actually happened.
    provider_failure: Option<String>,
}

impl ChildRun {
    /// Takes a delivered message into the Assignment. Before the model's first event the
    /// Assignment has no turns: the first Assistant Turn starts now, so the message steers it.
    pub(super) fn take_message(
        &self,
        live: &mut LiveSession,
        work: &mut Work,
        message: &Message,
    ) -> Result<(), AgentError> {
        if fresh_child_assignment(live.session()) {
            live.change(super::assistant_turns::start)?;
        }
        let mut draft = live.draft();
        queue_message(&mut draft, message)?;
        live.commit_or_report(draft);
        work.resync(live.session());
        Ok(())
    }

    /// Records the first stream failure a provider event revealed.
    pub(super) fn observe(&mut self, outcome: &CallOutcome) {
        if let Some(failure) = &outcome.failure {
            self.provider_failure.get_or_insert_with(|| failure.clone());
        }
    }

    /// Whether a provider failure ends this run. A message still queued waits for the next
    /// Assignment.
    pub(super) fn failed(&self) -> bool {
        self.provider_failure.is_some()
    }

    /// Ends the run: lets already-committing tools finish (even after an error exit), then
    /// settles the delegation with the outcome. `result` is the loop's own result.
    pub(super) async fn finish(
        &self,
        live: &mut LiveSession,
        work: &mut Work,
        result: &Result<(), AgentError>,
    ) -> Result<(), AgentError> {
        let drained = work.drain(live).await;
        let failure = result.as_ref().err().or(drained.as_ref().err());
        let outcome = self.settle(live.session(), failure);
        let cause = if failure.is_some() || self.provider_failure.is_some() {
            InterruptCause::ProviderFailure
        } else {
            InterruptCause::UserStop
        };
        live.change(|draft| {
            super::assistant_turns::interrupt(draft, cause);
            draft.apply_decider(|s| s.settle_delegation(outcome))
        })
        .map_err(|error| AgentError::Other(error.to_string()))?;
        // The outcome is on disk before the root imports it.
        if let Err(error) = live.flush().await {
            live.report_write_failure(&error);
            return Err(AgentError::Other(error.to_string()));
        }
        Ok(())
    }

    /// The child's settled outcome. A loop error or a drain error (`failure`) always wins, since
    /// it describes what actually happened; next a recorded provider failure; then whether the
    /// last Assistant Turn since the Assignment began finalized, with every User Turn answered,
    /// selects `Completed` (with its final answer, not the narration) over `Cancelled` (with the
    /// raw partial text). An earlier Assignment's answer is never returned as this one's.
    pub(super) fn settle(&self, session: &Session, failure: Option<&AgentError>) -> RunOutcome {
        let last = session.assignment_last_assistant_turn();
        let completed = last.is_some_and(|turn| turn.status() == TurnStatus::Finalized)
            && !session.has_unanswered_user_turn();
        let response = match last {
            Some(turn) if completed => turn.final_answer(),
            Some(turn) => turn.response_text(),
            None => String::new(),
        };
        if let Some(error) = failure {
            RunOutcome::Failed {
                error: error.to_string(),
                incomplete_response: response,
            }
        } else if let Some(error) = &self.provider_failure {
            RunOutcome::Failed {
                error: error.clone(),
                incomplete_response: response,
            }
        } else if completed {
            RunOutcome::Completed { response }
        } else {
            RunOutcome::Cancelled {
                incomplete_response: response,
            }
        }
    }
}
