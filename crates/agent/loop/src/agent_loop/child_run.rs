//! The run state of a delegated child loop and how it settles.

use super::AutoApproval;
use super::provider_call::CallOutcome;
use super::submission::{clear_finished_checklist, message_needs_preparation};
use super::work::Work;
use super::{LoopConfig, LoopEnv, LoopWiring, Next, run_agent_loop};
use crate::child_settings::ChildSettings;
use crate::command::Command;
use crate::subagents::ChildHandoff;
use miso_core::config::ToolLimits;
use miso_core::definitions::AgentCatalog;
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::ClientEnv;
use miso_core::prompt::PromptModeRegistry;
use miso_core::protocol::{Action, AgentError, Message, ReplySender, Sender};
use miso_core::provider::trait_def::Provider;
use miso_core::shell_permissions::{LoopRules, RememberSink, ShellPermissions};
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    Accumulation, InterruptCause, RunOutcome, Session, SessionKind, TurnId, UserMessage,
};
use miso_session::LiveSession;
use miso_tools::{SharedAdmission, ToolRegistry};
use std::sync::Arc;
use tokio::sync::mpsc;

/// One external Assignment. The CLI keeps its instructions and tools. Main sees the
/// same streamed Session, durable result and request replies as for a native child.
pub(crate) async fn external_child(
    mut commands: mpsc::UnboundedReceiver<Command>,
    client: Box<dyn miso_core::acp::AcpClient>,
    mut live: LiveSession,
    prompt: Option<String>,
    handoff: ChildHandoff,
) -> Result<Session, AgentError> {
    let result = run_external(&mut live, &*client, prompt, &mut commands).await;
    live.finish_request();
    handoff
        .servicing
        .store(false, std::sync::atomic::Ordering::SeqCst);
    commands.close();
    while let Some(command) = commands.recv().await {
        super::root_subagents::answer_drained(command, &live, Some(&handoff));
    }
    live.change(|draft| {
        draft.emit(miso_core::types::LiveChange::ExternalPermissions(
            Arc::default(),
        ))
    });
    let saved = ChildRun::default()
        .commit_outcome(&mut live, result.as_ref().err())
        .await;
    client.close().await;
    let session = live.session().clone();
    let closed = live.close().await;
    saved?;
    closed.map_err(|error| AgentError::Other(error.to_string()))?;
    Ok(session)
}

async fn run_external(
    live: &mut LiveSession,
    client: &dyn miso_core::acp::AcpClient,
    mut input: Option<String>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<(), AgentError> {
    let skills = Default::default();
    loop {
        // A Stop queued as the previous reply arrived owns the boundary before a follow-up.
        if input.is_none() {
            for _ in 0..commands.len() {
                let Ok(command) = commands.try_recv() else {
                    break;
                };
                match super::route_command(None, &skills, command, live).await {
                    Some(
                        super::Routed::Shutdown | super::Routed::Action(Action::Cancel { .. }),
                    ) => {
                        live.finish_request();
                        return Ok(());
                    }
                    Some(super::Routed::Message(message)) => {
                        accept_message(live, &message, None)?;
                    }
                    Some(super::Routed::Action(_)) => {
                        live.record_rejection(miso_core::protocol::Rejection::NotIdle)
                    }
                    None => {}
                }
                live.finish_request();
            }
        }
        // Only a new conversation needs the definition and original Assignment.
        // A resumed CLI already has its context. Deliver only newly queued turns.
        let text = if let Some(first) = input.take() {
            live.change(SessionDraft::start_assistant_turn)?;
            first
        } else {
            let mut draft = live.draft();
            let ids = draft.apply_certain_decider(Session::select_ready_user_turns);
            if ids.is_empty() {
                return Ok(());
            }
            let text = ids
                .into_iter()
                .map(|id| draft.session().user_turn(id).map(|turn| turn.text()))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| AgentError::Other("Missing queued ACP message".into()))?
                .join("\n\n");
            draft.accept_submitting_turn_on_first_provider_event()?;
            live.commit_or_report(draft);
            text
        };
        live.last_saved()
            .await
            .map_err(|error| AgentError::Other(error.to_string()))?;
        let held = &mut Default::default();
        let queue = (&mut *commands, held);
        let end = super::acp::prompt(live, client, text, &skills, queue, &mut None, None)
            .await
            .map_err(AgentError::Other)?;
        if !matches!(end, super::acp::End::Finished) {
            return Ok(());
        }
        live.change(super::assistant_turns::finalize)?;
    }
}

/// Starts one fresh delegated assignment and returns only after its terminal outcome is applied
/// to its Session. The child's record is saved by its Live Session, last when that is dropped.
/// Test support: production goes through `child_task_with_handoff`.
#[cfg(any(test, feature = "test-support"))]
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
        None,
    )
    .await
}

/// Whether a loop on `session` takes `action` from a Client: a root takes every one, a Subagent
/// only the answers to its calls and a Cancel.
pub(super) fn child_action_allowed(session: &Session, action: &Action) -> bool {
    matches!(session.kind(), SessionKind::Root { .. })
        || matches!(
            action,
            Action::Cancel { .. }
                | Action::ExternalPermission { .. }
                | Action::ToolApproval { .. }
                | Action::ToolResponse { .. }
        )
}

/// Whether a child loop may run on `session`: its Assignment is open, whether fresh, opened on a
/// message or command, or left open by a stop of Miso. A settled one has nothing to run.
fn runnable_assignment(session: &Session) -> bool {
    session.delegation().is_some_and(|d| !d.is_settled())
}

/// Queues `message` in the Subagent's Session and returns the User Turn the caller must load
/// File References and Skills for, if any.
///
/// Main's text is plain. The user's text loads when it carries a Skill or an `@file` the Agent
/// Catalog does not claim, and loading text never shares a User Turn with text that does not:
/// the loader reads every item of a turn, and a failed load removes the whole turn. A plain
/// message joins the User Turn open to input, or makes one that is Ready. A loading message
/// joins the last turn if that is Materializing, or makes one in the same draft, and closes it to
/// input. So no Pending turn is ever committed: commit the draft whole.
pub(crate) fn queue_message(
    draft: &mut SessionDraft,
    message: &Message,
    catalog: Option<&AgentCatalog>,
) -> Result<Option<TurnId>, AgentError> {
    let (text, loads) = match &message.from {
        Sender::Main => (UserMessage::new(message.text.clone()), false),
        Sender::User { skill } => {
            let text = UserMessage {
                content: message.text.clone(),
                skill_request: skill.clone(),
                piped: None,
                plan: None,
            };
            // The CLI resolves file mentions. Miso sends the user's literal text.
            let loads = matches!(
                draft.session().runtime(),
                miso_core::types::SessionRuntime::Native
            ) && message_needs_preparation(&text, catalog);
            (text, loads)
        }
        Sender::UserShellCall => {
            return Err(AgentError::Other("a command is run, not queued".into()));
        }
    };
    let loading = if loads {
        Some(queue_loading(draft, text)?)
    } else {
        queue_plain(draft, text)?;
        None
    };
    clear_finished_checklist(draft)?;
    Ok(loading)
}

fn queue_plain(draft: &mut SessionDraft, text: UserMessage) -> Result<(), AgentError> {
    if let Some(turn_id) = draft.session().open_accumulation_turn_id() {
        draft.apply_decider(|s| s.append_to_user_turn(turn_id, text))?;
    } else {
        let turn_id = draft.apply_decider(|s| s.create_pending_user_turn(text))?;
        draft.apply_decider(|s| s.mark_user_turn_ready(turn_id))?;
    }
    Ok(())
}

fn queue_loading(draft: &mut SessionDraft, text: UserMessage) -> Result<TurnId, AgentError> {
    let turn_id = match draft.session().joinable_materializing_turn_id() {
        Some(turn_id) => {
            *draft.accumulation_mut() = Accumulation::Open(turn_id);
            draft.apply_decider(|s| s.append_to_user_turn(turn_id, text))?;
            turn_id
        }
        None => {
            let turn_id = draft.apply_decider(|s| s.create_pending_user_turn(text))?;
            draft.apply_decider(|s| s.start_user_turn_materialization(turn_id))?;
            turn_id
        }
    };
    *draft.accumulation_mut() = Accumulation::Closed;
    Ok(turn_id)
}

/// Takes `message` under its own Request ID, so the Subagent's log holds an `Accepted` reply for
/// it and reopening reads it as delivered. A known id (taken here already, or before a restart)
/// does nothing. The value is the loading turn the caller must prepare, if any.
pub(crate) fn accept_message(
    live: &mut LiveSession,
    message: &Message,
    catalog: Option<&AgentCatalog>,
) -> Result<Option<TurnId>, AgentError> {
    if !live.begin_request(message.id, ReplySender::channel().0) {
        return Ok(None);
    }
    let mut draft = live.draft();
    let loading = queue_message(&mut draft, message, catalog)?;
    live.commit_or_report(draft);
    live.finish_request();
    Ok(loading)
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
    handoff: Option<ChildHandoff>,
    auto_approval: Option<AutoApproval<P>>,
    env: ClientEnv,
    catalog: Option<Arc<AgentCatalog>>,
) -> Result<Session, AgentError> {
    if !runnable_assignment(live.session()) {
        return Err(AgentError::Config(
            "child execution requires an open Assignment".into(),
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
            // Reads `@general` as the agent, not a file, in the user's text.
            catalog,
            ..LoopWiring::default()
        },
    })
    .await
}

/// Per-run state that only makes sense for a delegated child loop.
#[derive(Default)]
pub(super) struct ChildRun {
    pub(super) progress: super::child_progress::ChildProgress,
    /// The first provider-stream failure observed this run (stream error, an
    /// unterminated stream, or a tool-call-limit overflow). Recorded here
    /// rather than surfaced immediately so it can still lose to a later loop
    /// or drain error at settlement, which is what actually happened.
    provider_failure: Option<String>,
    /// The user's commands the restart handed over, run before the loop reads anything.
    start: Vec<Message>,
    /// The loop ends without settling, so that the next open of the root continues it.
    left_open: bool,
}

impl ChildRun {
    pub(super) fn new(handoff: Option<&ChildHandoff>) -> Self {
        Self {
            progress: Default::default(),
            provider_failure: None,
            left_open: false,
            start: handoff
                .map(|handoff| handoff.start.clone())
                .unwrap_or_default(),
        }
    }

    /// Ends the loop leaving its turn and Assignment as they are.
    pub(super) fn leave_open(&mut self) -> Next {
        self.left_open = true;
        Next::Leave
    }

    /// Runs the commands a restart opened this Assignment for. They run before the loop's first
    /// look, so its exit test never sees an Assignment with nothing running and nothing queued.
    pub(super) fn run_start(
        &mut self,
        env: &LoopEnv,
        registry: &ToolRegistry,
        live: &mut LiveSession,
        work: &mut Work,
    ) -> Result<(), AgentError> {
        std::mem::take(&mut self.start)
            .iter()
            .try_for_each(|command| self.take_message(env, registry, live, work, command))
    }

    /// Takes a delivered message into the Assignment. Before the model's first event the
    /// Assignment has no turns: the first Assistant Turn starts now, so the message steers it.
    /// A command runs at once, once: its Request ID is begun here and finished by the call.
    pub(super) fn take_message(
        &self,
        env: &LoopEnv,
        registry: &ToolRegistry,
        live: &mut LiveSession,
        work: &mut Work,
        message: &Message,
    ) -> Result<(), AgentError> {
        if live.session().has_fresh_child_assignment() {
            live.change(SessionDraft::start_assistant_turn)?;
        }
        if matches!(message.from, Sender::UserShellCall) {
            // A known id (a retry, or taken before a restart) runs nothing.
            if live.begin_request(message.id, ReplySender::channel().0) {
                work.submit_shell(registry, live, &message.text);
            }
            return Ok(());
        }
        match accept_message(live, message, env.catalog.as_deref())? {
            Some(turn_id) => work.prepare_user_turn(env, registry, live, turn_id, true),
            None => {
                work.resync(live.session());
                Ok(())
            }
        }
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
    /// settles the delegation with the outcome. `result` is the loop's own result. A run left
    /// open does neither: draining would log its waiting calls as cancelled. Dropping its work
    /// still cancels what runs.
    pub(super) async fn finish(
        &self,
        live: &mut LiveSession,
        work: &mut Work,
        result: &Result<(), AgentError>,
    ) -> Result<(), AgentError> {
        if self.left_open {
            return result.clone();
        }
        let drained = work.drain(live).await;
        let failure = result.as_ref().err().or(drained.as_ref().err());
        self.commit_outcome(live, failure).await
    }

    async fn commit_outcome(
        &self,
        live: &mut LiveSession,
        failure: Option<&AgentError>,
    ) -> Result<(), AgentError> {
        let outcome = self.settle(live.session(), failure);
        let cause = if failure.is_some() || self.provider_failure.is_some() {
            InterruptCause::ProviderFailure
        } else {
            InterruptCause::UserStop
        };
        live.change(|draft| {
            draft.interrupt_assistant_turn(cause);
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
        let answer = session.assignment_answer();
        let completed = answer.is_some();
        let response = answer.unwrap_or_else(|| session.partial_response());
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
