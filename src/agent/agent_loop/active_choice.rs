//! Active Choice: the Provider, Model and Mode the next Provider Call uses, and the only place
//! they change. It holds the call settings, the resolved Mode Prompt, the provider handle and how
//! to swap it, so a caller asks for a change and never touches the parts.

use super::prompt_decisions::refuse_reply;
use super::root_subagents::{RootSubagents, Routed, route_command};
use super::{TurnActivity, refuse, send_error};
use crate::agent::command::Command;
use crate::agent::command::submission::{ResolvedSubmission, resolve_submission};
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{Action, AgentError, Builtin, Outcome, ProviderStatus};
use crate::agent::types::event::Rejection;
use crate::agent::types::{CallSettings, LiveChange};
use crate::auth::CredentialStatus;
use crate::config::{ConfigState, ModelId, ProviderId, Setting};
use crate::prompt::{PromptMode, PromptModeRegistry};
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::mpsc;

/// How the root swaps providers at runtime: builds the provider for a provider name, and
/// reports each Provider Profile's local Credential status. Closures follow the seam of
/// `SubagentCoordinator::start_with`; `None` in the loop means "unavailable".
pub(crate) struct ProviderSwitch<P> {
    resolve: Box<dyn Fn(ProviderId) -> ProviderFuture<P> + Send + Sync>,
    statuses: Box<ProviderStatuses>,
}

type ProviderStatuses = dyn Fn() -> Vec<(ProviderId, CredentialStatus)> + Send + Sync;

type ProviderFuture<P> = Pin<Box<dyn std::future::Future<Output = Result<P, AgentError>> + Send>>;

impl<P> ProviderSwitch<P> {
    pub(crate) fn new(
        resolve: impl Fn(ProviderId) -> ProviderFuture<P> + Send + Sync + 'static,
        statuses: impl Fn() -> Vec<(ProviderId, CredentialStatus)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            resolve: Box::new(resolve),
            statuses: Box::new(statuses),
        }
    }
}

impl ProviderSwitch<Arc<ActiveProvider>> {
    /// The production switch: providers and statuses both come from `providers`.
    // auth_path is unused since statuses moved to ProviderPool; removal tracked in bd miso-48b.
    pub(crate) fn from_pool(providers: ProviderPool, _auth_path: PathBuf) -> Self {
        let statuses = providers.clone();
        Self::new(
            move |provider| {
                let providers = providers.clone();
                Box::pin(async move { providers.get(&provider).await.map_err(AgentError::from) })
            },
            move || statuses.statuses(),
        )
    }
}

/// What a change to the Active Choice did.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Change {
    /// The choice now holds the requested value.
    Applied,
    /// Refused, failed or abandoned; the choice is as it was and an error may be published.
    Unchanged,
    /// Shutdown arrived while a provider switch resolved; the loop must end.
    Shutdown,
}

/// What an idle `SetModel` needs to stay responsive while a provider switch resolves.
pub(super) struct SwitchWait<'a> {
    commands: &'a mut mpsc::UnboundedReceiver<Command>,
    /// Background children, so their approvals and answers still reach them.
    children: Option<&'a mut RootSubagents>,
    skills: &'a crate::skills::SkillCatalog,
}

impl<'a> SwitchWait<'a> {
    pub(super) fn new(
        commands: &'a mut mpsc::UnboundedReceiver<Command>,
        children: Option<&'a mut RootSubagents>,
        skills: &'a crate::skills::SkillCatalog,
    ) -> Self {
        Self {
            commands,
            children,
            skills,
        }
    }
}

pub(super) struct ActiveChoice<P> {
    settings: CallSettings,
    modes: PromptModeRegistry,
    mode: PromptMode,
    provider: Arc<P>,
    switch: Option<ProviderSwitch<P>>,
    /// The provider's definition changed in a `/reload` that could not rebuild it (a turn was
    /// running, or the rebuild failed). The choice keeps asking until the provider is replaced,
    /// so a later idle `/reload` still picks up the new definition.
    stale: bool,
}

impl<P> ActiveChoice<P> {
    /// Starts on `mode_id`; an unknown mode is a configuration error.
    pub(super) fn new(
        provider: P,
        settings: CallSettings,
        modes: PromptModeRegistry,
        mode_id: &str,
        switch: Option<ProviderSwitch<P>>,
    ) -> Result<Self, AgentError> {
        let mode = modes
            .get(mode_id)
            .cloned()
            .ok_or_else(|| AgentError::Config(format!("unsupported mode '{mode_id}'")))?;
        Ok(Self {
            settings,
            modes,
            mode,
            provider: Arc::new(provider),
            switch,
            stale: false,
        })
    }

    pub(super) fn settings(&self) -> &CallSettings {
        &self.settings
    }

    pub(super) fn mode(&self) -> &PromptMode {
        &self.mode
    }

    /// The provider the next call streams from. A call owns its handle, so a later swap never
    /// reaches a call that is open: the swap only happens while none is.
    pub(super) fn provider(&self) -> Arc<P> {
        self.provider.clone()
    }

    /// Tells the provider the Session `session_id` ended.
    pub(super) fn end_session(&self, session_id: uuid::Uuid)
    where
        P: Provider,
    {
        P::end_session(&self.provider, session_id);
    }

    /// The providers with their credential status, `current` marked; `None` when provider
    /// switching is unavailable.
    pub(super) fn provider_statuses(&self, current: ProviderId) -> Option<Vec<ProviderStatus>> {
        let switch = self.switch.as_ref()?;
        Some(
            (switch.statuses)()
                .into_iter()
                .map(|(kind, status)| ProviderStatus {
                    current: kind == current,
                    kind,
                    status,
                })
                .collect(),
        )
    }

    /// Answers `/provider`: the providers for the picker when idle, otherwise why not.
    pub(super) fn choose_provider(
        &self,
        current: ProviderId,
        activity: TurnActivity,
    ) -> Result<Vec<ProviderStatus>, Rejection> {
        match (self.provider_statuses(current), activity) {
            (None, _) => Err(Rejection::ProviderUnavailable),
            (Some(_), TurnActivity::Running) => Err(Rejection::NotIdle),
            (Some(entries), TurnActivity::Idle) => Ok(entries),
        }
    }

    /// Switches the Mode Prompt for future provider calls and publishes it; an unknown mode is
    /// reported as an error and changes nothing.
    pub(super) fn set_mode(&mut self, mode_id: &str, live: &mut LiveSession) -> Change {
        let Some(mode) = self.modes.get(mode_id) else {
            send_error(
                live,
                AgentError::Config(format!("unsupported mode '{mode_id}'")),
            );
            live.record_rejection(Rejection::UnknownMode(mode_id.to_string()));
            return Change::Unchanged;
        };
        self.mode = mode.clone();
        live.change(|draft| draft.emit(LiveChange::Mode(mode_id.to_string())));
        Change::Applied
    }

    /// Applies the reloaded Mode registry and saved Model, Mode and reasoning effort to the
    /// choice. `changed` are the providers whose definition changed. A Model for the caller to
    /// switch when it can is returned for another provider, or for this one when its definition
    /// changed (now or in an earlier reload that could not rebuild it).
    pub(super) fn apply_reloaded(
        &mut self,
        modes: PromptModeRegistry,
        state: &ConfigState,
        changed: &[ProviderId],
        live: &mut LiveSession,
    ) -> Option<ModelId> {
        self.stale |= changed.contains(&self.settings.model.provider());
        self.modes = modes;
        // The config may be newer than this reload's Modes; the reload that brings the Mode is
        // queued behind it.
        if self.mode.id() != state.saved.mode && self.modes.get(&state.saved.mode).is_some() {
            let _ = self.set_mode(&state.saved.mode, live);
        }
        let effort = state.effective_reasoning_effort();
        if self.settings.reasoning_effort != effort {
            self.settings.reasoning_effort = effort;
            live.change(|draft| draft.set_reasoning_effort(effort));
        }
        let model = state.effective_model();
        if self.settings.model.provider() != model.provider() {
            return Some(model);
        }
        if self.settings.model != model {
            let _ = self.apply_model(model, live);
        }
        // Same provider: a stale one is rebuilt through `set_model` with the model now held.
        self.stale.then(|| self.settings.model.clone())
    }

    /// Applies a `/config` Set to the live choice. Settings that only need saving apply
    /// trivially; a Model follows `set_model`.
    pub(super) async fn apply_setting(
        &mut self,
        setting: &Setting,
        wait: Option<SwitchWait<'_>>,
        live: &mut LiveSession,
    ) -> Change
    where
        P: Provider,
    {
        match setting {
            Setting::Model(model) => self.set_model(model.clone(), wait, live).await,
            Setting::Mode(mode_id) => self.set_mode(mode_id, live),
            Setting::ReasoningEffort(effort) => {
                self.settings.reasoning_effort = *effort;
                live.change(|draft| draft.set_reasoning_effort(*effort));
                Change::Applied
            }
            Setting::Theme(_)
            | Setting::LogLevel(_)
            | Setting::MaxConcurrentAgents(_)
            | Setting::GitTimeout(_)
            | Setting::ToolLimit(..)
            | Setting::ShellRules(_)
            | Setting::ReadRoots(_)
            | Setting::DecisionModel(_)
            | Setting::AutoApproval(_)
            | Setting::Fullscreen(_)
            | Setting::FlushOnExit(_)
            | Setting::SandboxMode(_)
            | Setting::ProjectTrust(..)
            | Setting::ProjectServers(..)
            | Setting::McpServerEnabled(..) => Change::Applied,
        }
    }

    /// Switches the model within the current provider for future provider calls.
    fn apply_model(&mut self, model: ModelId, live: &mut LiveSession) -> Change {
        self.settings.model = model.clone();
        live.change(|draft| draft.set_model(model));
        Change::Applied
    }

    /// Changes the Model. `wait` is `None` in a phase that holds the provider (startup or
    /// stream): a model of the current provider applies, another provider is refused. When idle,
    /// a cross-provider switch resolves the new provider while still serving Shutdown and Cancel
    /// (either abandons the switch), routing child commands, accepting `/quit` and refusing
    /// everything else, then swaps provider, settings and Session settings; the commit logs the
    /// new Model ID. A failed resolution reports an error and changes nothing.
    pub(super) async fn set_model(
        &mut self,
        model: ModelId,
        wait: Option<SwitchWait<'_>>,
        live: &mut LiveSession,
    ) -> Change
    where
        P: Provider,
    {
        // A pick on the provider an Unavailable one stands in for resolves it again, so a credential
        // added since is picked up, and so does a provider whose definition changed; the phases
        // that hold the provider keep today's behaviour.
        let same_provider = model.provider() == self.settings.model.provider();
        let rebuild = self.stale || self.provider.unavailable().is_some();
        if same_provider && (wait.is_none() || !rebuild) {
            return self.apply_model(model, live);
        }
        let Some(mut wait) = wait else {
            refuse(live, Rejection::NotIdle);
            return Change::Unchanged;
        };
        let provider = model.provider();
        let Some(switch) = self.switch.as_ref() else {
            refuse(live, Rejection::ProviderUnavailable);
            return Change::Unchanged;
        };
        let mut resolving = (switch.resolve)(provider.clone());
        let resolved = loop {
            tokio::select! {
                biased;
                cmd = wait.commands.recv() => {
                    let Some(cmd) = cmd else {
                        live.record_rejection(Rejection::SwitchCancelled);
                        return Change::Shutdown;
                    };
                    // The switch's own request is put aside: what arrives now is answered on
                    // its own. Cancel or Shutdown abandons the switch.
                    let switch_request = live.suspend_request();
                    let routed =
                        route_command(wait.children.as_deref_mut(), wait.skills, cmd, live).await;
                    let change = match routed {
                        Some(Routed::Shutdown) => Some(Change::Shutdown),
                        Some(Routed::Action(Action::Cancel { .. })) => Some(Change::Unchanged),
                        Some(Routed::Action(other)) => {
                            answer_while_switching(other, wait.skills, live);
                            None
                        }
                        // Only a Subagent's coordinator delivers a Message, and a Subagent never
                        // switches provider.
                        Some(Routed::Message(_)) | None => None,
                    };
                    live.finish_request();
                    live.resume_request(switch_request);
                    if let Some(change) = change {
                        live.record_rejection(Rejection::SwitchCancelled);
                        return change;
                    }
                }
                resolved = &mut resolving => break resolved,
            }
        };
        match resolved {
            Ok(new_provider) => {
                tracing::info!(from = %self.settings.model, to = %model, "switched provider");
                // The provider left must not keep anything for this Session.
                self.end_session(live.session().id());
                self.provider = Arc::new(new_provider);
                self.stale = false;
                self.apply_model(model, live)
            }
            Err(error) => {
                tracing::warn!(provider = provider.as_str(), %error, "provider switch failed");
                let reason = match &error {
                    AgentError::Provider(
                        crate::provider::types::ProviderError::Credential(reason)
                        | crate::provider::types::ProviderError::Configuration(reason),
                    ) => reason.clone(),
                    _ => "credentials unavailable".to_string(),
                };
                let message = format!("could not switch to {}: {reason}", provider.as_str());
                refuse(live, Rejection::SwitchFailed(message));
                Change::Unchanged
            }
        }
    }
}

/// Answers a root command that arrived while a provider switch resolves: `/quit` is accepted
/// (the UI then sends Shutdown) and everything else is refused in the form its sender expects,
/// so a decision or answer is offered again rather than left marked as sent.
fn answer_while_switching(
    command: Action,
    skills: &crate::skills::SkillCatalog,
    live: &mut LiveSession,
) {
    match command {
        Action::SubmitComposer { text, .. } => match resolve_submission(&text, skills) {
            Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => live.record_outcome(Outcome::Exit),
            _ => live.record_rejection(Rejection::SwitchInProgress),
        },
        other => refuse_reply(
            live,
            other,
            &Rejection::SwitchInProgress.to_string(),
            Rejection::SwitchInProgress,
        ),
    }
}
