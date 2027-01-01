//! Active Choice: the Provider, Model and Mode the next Provider Call uses, and the only place
//! they change. It holds the call settings, the resolved Mode Prompt, the provider handle and how
//! to swap it, so a caller asks for a change and never touches the parts.

use super::prompt_decisions::refuse_reply;
use super::root_subagents::{RootSubagents, Routed, route_command};
use super::{record_mode, refuse, send_error};
use crate::command::Command;
use crate::command::submission::{ResolvedSubmission, resolve_submission};
use crate::reload::RootReload;
use miso_core::config::{ConfigState, ModelId, ProviderId, Setting};
use miso_core::prompt::{PromptMode, PromptModeRegistry};
use miso_core::protocol::{Action, AgentError, Builtin, Outcome, ProviderStatus};
use miso_core::provider::trait_def::Provider;
use miso_core::providers::SharedProviders;
use miso_core::types::event::Rejection;
use miso_core::types::{CallSettings, LiveChange};
use miso_session::LiveSession;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::mpsc;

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
    skills: &'a miso_core::skills::SkillCatalog,
    /// A `/reload` that arrived while the switch resolved is kept here, in arrival order, and
    /// applied by the loop once the switch has ended.
    held_reloads: &'a mut VecDeque<Box<RootReload>>,
}

impl<'a> SwitchWait<'a> {
    pub(super) fn new(
        commands: &'a mut mpsc::UnboundedReceiver<Command>,
        children: Option<&'a mut RootSubagents>,
        skills: &'a miso_core::skills::SkillCatalog,
        held_reloads: &'a mut VecDeque<Box<RootReload>>,
    ) -> Self {
        Self {
            commands,
            children,
            skills,
            held_reloads,
        }
    }
}

pub(super) struct ActiveChoice<P> {
    settings: CallSettings,
    modes: PromptModeRegistry,
    mode: PromptMode,
    provider: Arc<P>,
    switch: Option<SharedProviders<P>>,
    /// The provider's definition changed in a `/reload` that could not rebuild it (a turn was
    /// running, or the rebuild failed). The choice keeps asking until the provider is replaced,
    /// so a later idle `/reload` still picks up the new definition.
    stale: bool,
    terminals: Vec<std::sync::Weak<()>>,
}

impl<P> ActiveChoice<P> {
    /// Starts on `mode_id`; an unknown mode is a configuration error.
    pub(super) fn new(
        provider: P,
        settings: CallSettings,
        modes: PromptModeRegistry,
        mode_id: &str,
        switch: Option<SharedProviders<P>>,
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
            terminals: Vec::new(),
        })
    }

    pub(super) fn attach_terminal(&mut self, seat: std::sync::Weak<()>) {
        self.terminals.retain(|t| t.strong_count() > 0);
        self.terminals.push(seat);
    }

    pub(super) fn supports_review(&self) -> bool {
        self.terminals.iter().any(|t| t.strong_count() > 0)
    }

    pub(super) fn settings(&self) -> &CallSettings {
        &self.settings
    }

    pub(super) fn mode(&self) -> &PromptMode {
        &self.mode
    }

    /// Mode `id`, if it still exists.
    pub(super) fn mode_named(&self, id: &str) -> Option<&PromptMode> {
        self.modes.get(id)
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
            switch
                .statuses()
                .into_iter()
                .map(|(kind, status)| ProviderStatus {
                    current: kind == current,
                    kind,
                    status,
                })
                .collect(),
        )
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
        record_mode(live, mode_id);
        live.change(|draft| draft.emit(LiveChange::Mode(mode_id.to_string())));
        Change::Applied
    }

    /// The Mode a reload of `modes` and `state` switches to, if it changes the Mode. The config
    /// may be newer than the reload's Modes; the reload that brings the Mode is queued behind it.
    pub(super) fn reloaded_mode<'a>(
        &self,
        modes: &PromptModeRegistry,
        state: &'a ConfigState,
    ) -> Option<&'a str> {
        let saved = &state.saved.mode;
        (self.mode.id() != saved && modes.get(saved).is_some()).then_some(saved)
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
        let mode = self.reloaded_mode(&modes, state);
        self.modes = modes;
        if let Some(mode) = mode {
            let _ = self.set_mode(mode, live);
        }
        let effort = state.effective_reasoning_effort();
        if self.settings.reasoning_effort != effort {
            self.settings.reasoning_effort = effort;
            live.change(|draft| draft.set_reasoning_effort(effort));
        }
        let model = state.effective_model();
        // The Agent can replace its native provider on reload. Only the
        // selecting Client can move to a conversation owned by a CLI.
        if self.switch.as_ref().is_some_and(|pool| {
            matches!(
                pool.credential_status(&model.provider()),
                miso_core::credentials::CredentialStatus::CliManaged
            )
        }) {
            return None;
        }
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
            | Setting::Verbosity(_)
            | Setting::Cursor(_)
            | Setting::CursorBlink(_)
            | Setting::FlushOnExit(_)
            | Setting::SelfUpdate(_)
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
        let providers = Arc::clone(switch);
        let mut resolving = providers.get(provider.clone());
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
                    if let Command::PlanReviews(seat) = cmd {
                        self.attach_terminal(seat);
                        continue;
                    }
                    // A `/reload` is not a Request, so nothing answers it: hold it, and the
                    // loop applies it through the normal reload path once the switch ends.
                    if let Command::Reload(reload) = cmd {
                        wait.held_reloads.push_back(reload);
                        continue;
                    }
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
                resolved = &mut resolving => break resolved.map_err(AgentError::from),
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
                        miso_core::provider::types::ProviderError::Credential(reason)
                        | miso_core::provider::types::ProviderError::Configuration(reason),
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
    skills: &miso_core::skills::SkillCatalog,
    live: &mut LiveSession,
) {
    match command {
        Action::SubmitComposer { text, .. } => match resolve_submission(&text, skills) {
            Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => live.record_outcome(Outcome::Exit),
            _ => live.record_rejection(Rejection::SwitchInProgress),
        },
        Action::SubmitPiped { .. } => live.record_rejection(Rejection::SwitchInProgress),
        // No turn is active while a switch waits, so there is nothing to send now.
        Action::SendQueued => {}
        other => refuse_reply(
            live,
            other,
            &Rejection::SwitchInProgress.to_string(),
            Rejection::SwitchInProgress,
        ),
    }
}
