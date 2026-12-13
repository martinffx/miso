//! Automated-review wiring for the agent loop: the cloneable `AutoApproval` handle, top-of-loop
//! review synchronization, applying decision-model rulings, and disabling auto-approval when
//! `decision_model` is cleared in config.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::watch;

use super::active_choice::load_auth_store_or_default;
use super::prompt_decisions::{self, Applied, Denial};
use super::provider_call::{CallStage, ProviderCall};
use super::work::Work;
use super::{LoopEnv, send_error};
use crate::agent::auto_approval::{
    ResolveProviderFuture, ReviewResolver, ReviewTicket, Reviews, Ruling as AutoRuling,
};
use crate::agent::config_owner::ConfigOwner;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::AgentError;
use crate::agent::shell_permissions::LoopRules;
use crate::agent::types::event::Rejection;
use crate::agent::types::{
    Approver, GateReview, ItemId, ReviewReason, Session, ToolItem, ToolItemStatus,
};
use crate::auth::{CredentialStatus, credential_status};
use crate::config::{ConfigState, ModelId, ProviderKind, SavedDefaults};
use crate::identity::Same;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;

/// Checks current local or environment credential status for `kind`.
pub(crate) fn provider_credential_status(
    auth_path: &std::path::Path,
    kind: ProviderKind,
) -> CredentialStatus {
    let store = load_auth_store_or_default(auth_path);
    credential_status(kind, &store, |name| std::env::var(name).ok())
}

#[cfg(test)]
fn missing_credential_status(kind: ProviderKind) -> CredentialStatus {
    credential_status(kind, &Default::default(), |_| None)
}

/// Cloneable handle providing live toggle state, `decision_model` resolution, credential checks,
/// and provider building for automated call reviews.
pub(crate) struct AutoApproval<P> {
    enabled: watch::Receiver<bool>,
    resolve: Arc<dyn Fn(ProviderKind) -> ResolveProviderFuture<P> + Send + Sync>,
    credential_status: Arc<dyn Fn(ProviderKind) -> CredentialStatus + Send + Sync>,
    config: Option<ConfigOwner>,
    fallback_decision_model: Option<ModelId>,
}

impl<P> Clone for AutoApproval<P> {
    fn clone(&self) -> Self {
        Self {
            enabled: self.enabled.clone(),
            resolve: Arc::clone(&self.resolve),
            credential_status: Arc::clone(&self.credential_status),
            config: self.config.clone(),
            fallback_decision_model: self.fallback_decision_model.clone(),
        }
    }
}

impl AutoApproval<Arc<ActiveProvider>> {
    /// Production handle backed by `ProviderPool`, `auth_path` credential status, and `ConfigOwner`.
    pub(crate) fn from_pool(
        providers: ProviderPool,
        auth_path: PathBuf,
        config: Option<ConfigOwner>,
    ) -> (Self, watch::Sender<bool>) {
        let cred_auth_path = auth_path;
        let (toggle_tx, toggle_rx) = watch::channel(false);
        let handle = Self {
            enabled: toggle_rx,
            resolve: Arc::new(move |kind| {
                let providers = providers.clone();
                Box::pin(async move {
                    providers
                        .get(kind.as_str())
                        .await
                        .map(Arc::new)
                        .map_err(AgentError::from)
                })
            }),
            credential_status: Arc::new(move |kind| {
                provider_credential_status(&cred_auth_path, kind)
            }),
            config,
            fallback_decision_model: None,
        };
        (handle, toggle_tx)
    }
}

impl<P> AutoApproval<P> {
    /// Constructs a handle with custom provider-resolution and credential-check closures, falling
    /// back to `decision_model` when no `ConfigOwner` is attached.
    #[cfg(test)]
    pub(crate) fn new(
        decision_model: Option<ModelId>,
        config: Option<ConfigOwner>,
        resolve: impl Fn(ProviderKind) -> ResolveProviderFuture<P> + Send + Sync + 'static,
        has_credentials: impl Fn(ProviderKind) -> bool + Send + Sync + 'static,
    ) -> (Self, watch::Sender<bool>) {
        let (toggle_tx, toggle_rx) = watch::channel(false);
        let handle = Self {
            enabled: toggle_rx,
            resolve: Arc::new(resolve),
            credential_status: Arc::new(move |kind| {
                if has_credentials(kind) {
                    CredentialStatus::Available
                } else {
                    missing_credential_status(kind)
                }
            }),
            config,
            fallback_decision_model: decision_model,
        };
        (handle, toggle_tx)
    }

    pub(crate) fn is_enabled(&self) -> bool {
        *self.enabled.borrow()
    }

    pub(crate) fn credential_status(&self, kind: ProviderKind) -> CredentialStatus {
        (self.credential_status)(kind)
    }

    pub(crate) fn has_credentials(&self, kind: ProviderKind) -> bool {
        matches!(self.credential_status(kind), CredentialStatus::Available)
    }

    /// Computes whether a fresh Session should start with auto-approval enabled given `saved`.
    pub(crate) fn initial_for_saved(&self, saved: &SavedDefaults) -> bool {
        saved.auto_approval
            && saved
                .decision_model
                .as_ref()
                .is_some_and(|model| self.has_credentials(model.provider()))
    }

    /// Computes initial auto-approval for `/clear` from live `ConfigOwner` or the Session's
    /// published config.
    pub(super) fn initial_for_live(&self, live: &LiveSession) -> bool {
        let config = self
            .config
            .as_ref()
            .map(|owner| owner.follow().current())
            .or_else(|| live.session().live().config().cloned());
        config.is_some_and(|state| self.initial_for_saved(&state.saved))
    }

    fn current_decision_model(&self) -> Option<ModelId> {
        match &self.config {
            Some(owner) => owner.follow().current().saved.decision_model.clone(),
            None => self.fallback_decision_model.clone(),
        }
    }
}

impl<P: Provider + Send + Sync + 'static> ReviewResolver for AutoApproval<P> {
    type Provider = P;

    fn decision_model(&self) -> Option<ModelId> {
        self.current_decision_model()
    }

    fn resolve_provider(&self, kind: ProviderKind) -> ResolveProviderFuture<Self::Provider> {
        (self.resolve)(kind)
    }
}

/// Top-of-loop review synchronization: runs `recheck` over all `gated_calls()`, starts automated
/// reviews for remaining `Manual` calls when Auto Approval is enabled, and syncs active review
/// tasks whenever the `Session` has changed since `last_review_session`.
pub(super) fn sync_top<P: Provider + Send + Sync + 'static>(
    live: &mut LiveSession,
    env: LoopEnv<'_>,
    work: &mut Work,
    call: &mut ProviderCall,
    auto_approval: Option<&AutoApproval<P>>,
    reviews: &mut Reviews,
    last_review_session: &mut Option<Session>,
) {
    if last_review_session
        .as_ref()
        .is_some_and(|prev| prev.same(live.session()))
    {
        return;
    }
    if call.stage() == CallStage::Idle {
        if !live.session().gated_calls().is_empty()
            && let Some(applied) = prompt_decisions::recheck(live, env.rules)
        {
            applied.settle(live, work, call);
        }
        if auto_approval.is_some_and(AutoApproval::is_enabled) {
            begin_reviews(live);
        }
    }
    if let Some(auto) = auto_approval {
        reviews.sync(live.session(), auto);
    }
    *last_review_session = Some(live.session().clone());
}

fn begin_reviews(live: &mut LiveSession) {
    let ids: Vec<ItemId> = live
        .session()
        .gated_calls()
        .into_iter()
        .filter(|tool| tool.review().is_some_and(GateReview::is_manual))
        .map(ToolItem::id)
        .collect();
    if ids.is_empty() {
        return;
    }
    let mut draft = live.draft();
    for id in ids {
        if let Err(err) = draft.apply_decider(|s| s.begin_review(id)) {
            send_error(live, AgentError::from(err));
            return;
        }
    }
    live.commit_or_report(draft);
}

/// Applies one completed decision-model ruling if Auto Approval is still enabled, `ticket` has not
/// been superseded, and `item_id` is still `AwaitingApproval` in `GateReview::Reviewing`.
#[must_use]
pub(super) fn apply<P>(
    live: &mut LiveSession,
    rules: &LoopRules,
    auto_approval: Option<&AutoApproval<P>>,
    reviews: &Reviews,
    item_id: ItemId,
    ticket: ReviewTicket,
    ruling: AutoRuling,
) -> Option<Applied> {
    let auto = auto_approval?;
    if !auto.is_enabled() {
        return None;
    }
    // `Reviews::next` already popped `(item_id, ticket)` when it was active, so a stale ruling is
    // one whose `item_id` now holds a different active ticket (or whose call left `Reviewing`).
    if reviews
        .ticket(item_id)
        .is_some_and(|active| active != ticket)
    {
        return None;
    }
    let still_reviewing = live.session().gated_calls().into_iter().any(|tool| {
        tool.id() == item_id
            && tool.status() == ToolItemStatus::AwaitingApproval
            && tool.is_reviewing()
    });
    if !still_reviewing {
        return None;
    }
    match ruling {
        AutoRuling::Approve => prompt_decisions::decide_with(
            live,
            &[item_id],
            &prompt_decisions::Ruling::Approve(Approver::Model),
            rules,
        ),
        AutoRuling::Deny(reason) => prompt_decisions::decide_with(
            live,
            &[item_id],
            &prompt_decisions::Ruling::Deny(Denial::Model(reason)),
            rules,
        ),
        AutoRuling::Escalate(reason) => {
            let mut draft = live.draft();
            match draft.apply_decider(|s| s.escalate_review(item_id, reason)) {
                Ok(()) => live.commit_or_report(draft),
                Err(err) => send_error(live, AgentError::from(err)),
            }
            None
        }
    }
}

/// Turns Auto Approval on or off for a root Session. Turning on requires a configured
/// `decision_model` with local credentials; turning off escalates any `Reviewing` calls.
pub(super) fn set_auto_approval<P>(
    live: &mut LiveSession,
    auto_approval: Option<&AutoApproval<P>>,
    toggle: Option<&watch::Sender<bool>>,
    enabled: bool,
) {
    if enabled {
        let Some((auto, model)) =
            auto_approval.and_then(|auto| auto.current_decision_model().map(|model| (auto, model)))
        else {
            live.record_rejection(Rejection::AutoApprovalUnavailable(
                "set decision_model to use auto approval".into(),
            ));
            return;
        };
        if let CredentialStatus::Missing { hint } = auto.credential_status(model.provider()) {
            live.record_rejection(Rejection::AutoApprovalUnavailable(hint));
            return;
        }
    }
    apply_auto_approval_change(live, toggle, enabled, "auto approval turned off");
}

/// When a published config clears `decision_model` while Auto Approval is enabled on a root
/// Session, turns Auto Approval off, escalates any `Reviewing` calls, and updates the toggle.
pub(super) fn on_config_saved(
    live: &mut LiveSession,
    config: &ConfigState,
    toggle: Option<&watch::Sender<bool>>,
) {
    if config.saved.decision_model.is_some() || !live.session().auto_approval() {
        return;
    }
    apply_auto_approval_change(live, toggle, false, "decision_model cleared");
}

fn apply_auto_approval_change(
    live: &mut LiveSession,
    toggle: Option<&watch::Sender<bool>>,
    enabled: bool,
    escalate_reason: &str,
) {
    let reviewing: Vec<ItemId> = if enabled {
        Vec::new()
    } else {
        live.session()
            .gated_calls()
            .into_iter()
            .filter(|tool| tool.is_reviewing())
            .map(ToolItem::id)
            .collect()
    };
    let mut draft = live.draft();
    if let Err(err) = draft.apply_decider(|s| s.set_auto_approval(enabled)) {
        send_error(live, AgentError::Other(err.to_string()));
        return;
    }
    if !reviewing.is_empty() {
        let reason = ReviewReason::from_model_text(escalate_reason);
        for id in reviewing {
            if let Err(err) = draft.apply_decider(|s| s.escalate_review(id, reason.clone())) {
                send_error(live, AgentError::from(err));
                return;
            }
        }
    }
    live.commit_or_report(draft);
    if let Some(toggle) = toggle {
        toggle.send_replace(enabled);
    }
}
