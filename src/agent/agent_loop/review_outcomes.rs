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
    ResolveProviderFuture, ReviewResolver, ReviewTicket, Reviews, Ruling,
};
use crate::agent::config_owner::ConfigOwner;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::AgentError;
use crate::agent::shell_permissions::LoopRules;
use crate::agent::types::event::{Rejection, SessionDraft};
use crate::agent::types::{Approver, ItemId, ReviewReason, Session, ToolItem, ToolItemStatus};
use crate::auth::{CredentialStatus, Readiness, credential_status};
use crate::config::{ConfigState, ModelId, ProviderId, ProviderKind, ProviderTable, SavedDefaults};
use crate::identity::Same;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;

/// Checks current local or environment credential status for a built-in `provider`.
fn provider_credential_status(
    auth_path: &std::path::Path,
    provider: &ProviderId,
) -> CredentialStatus {
    let store = load_auth_store_or_default(auth_path);
    let table = ProviderTable::built_in();
    match ProviderKind::resolve(provider, &table) {
        Some(kind) => credential_status(&kind, &table, &store, |name| std::env::var(name).ok()),
        // A configured profile's variable is resolved by the Provider Pool where one is held.
        None => CredentialStatus::Available,
    }
}

/// Resolves initial `(auto_approval, error)` for a fresh root Session from `saved` and a
/// credential-status lookup for the configured `decision_model` provider.
fn resolve_initial_auto_approval(
    saved: &SavedDefaults,
    credential_status: impl FnOnce(ProviderId) -> CredentialStatus,
) -> (bool, Option<AgentError>) {
    if !saved.auto_approval {
        return (false, None);
    }
    let Some(model) = saved.decision_model.as_ref() else {
        return (
            false,
            Some(AgentError::Config(
                "auto_approval disabled: set decision_model".into(),
            )),
        );
    };
    let status = credential_status(model.provider());
    match status.readiness(model.provider().as_str()) {
        Readiness::Blocked(hint) => (
            false,
            Some(AgentError::Config(format!(
                "auto_approval disabled: {hint}"
            ))),
        ),
        Readiness::Ready | Readiness::Unchecked(_) => (true, None),
    }
}

/// Resolves initial `(auto_approval, error)` for a fresh root Session against `auth_path`.
pub(crate) fn initial_auto_approval(
    saved: &SavedDefaults,
    auth_path: &std::path::Path,
) -> (bool, Option<AgentError>) {
    resolve_initial_auto_approval(saved, |provider| {
        provider_credential_status(auth_path, &provider)
    })
}

#[cfg(test)]
fn missing_credential_status(provider: &ProviderId) -> CredentialStatus {
    let table = ProviderTable::built_in();
    match ProviderKind::resolve(provider, &table) {
        Some(kind) => credential_status(&kind, &table, &Default::default(), |_| None),
        None => CredentialStatus::Missing {
            hint: format!("unknown provider '{provider}'"),
        },
    }
}

/// Cloneable handle providing live toggle state, `decision_model` resolution, credential checks,
/// and provider building for automated call reviews.
pub(crate) struct AutoApproval<P> {
    enabled: watch::Receiver<bool>,
    resolve: Arc<dyn Fn(ProviderId) -> ResolveProviderFuture<P> + Send + Sync>,
    credential_status: Arc<dyn Fn(ProviderId) -> CredentialStatus + Send + Sync>,
    config: watch::Receiver<Arc<ConfigState>>,
}

/// Non-generic receiver-side handle passed from the root to child coordinators without exposing
/// the root's toggle writer or mutable config ownership.
#[derive(Clone)]
pub(crate) struct ChildAutoApproval {
    enabled: watch::Receiver<bool>,
    credential_status: Arc<dyn Fn(ProviderId) -> CredentialStatus + Send + Sync>,
    config: watch::Receiver<Arc<ConfigState>>,
}

impl ChildAutoApproval {
    /// Reattaches a provider resolver for a child loop.
    pub(crate) fn into_auto_approval<P>(
        self,
        resolve: impl Fn(ProviderId) -> ResolveProviderFuture<P> + Send + Sync + 'static,
    ) -> AutoApproval<P> {
        AutoApproval {
            enabled: self.enabled,
            resolve: Arc::new(resolve),
            credential_status: self.credential_status,
            config: self.config,
        }
    }
}

impl<P> Clone for AutoApproval<P> {
    fn clone(&self) -> Self {
        Self {
            enabled: self.enabled.clone(),
            resolve: Arc::clone(&self.resolve),
            credential_status: Arc::clone(&self.credential_status),
            config: self.config.clone(),
        }
    }
}

impl AutoApproval<Arc<ActiveProvider>> {
    /// Production handle backed by `ProviderPool`, `auth_path` credential status, and `ConfigOwner`.
    pub(crate) fn from_pool(
        providers: ProviderPool,
        _auth_path: PathBuf,
        config: &ConfigOwner,
    ) -> (Self, watch::Sender<bool>) {
        let credential_pool = providers.clone();
        let (toggle_tx, toggle_rx) = watch::channel(false);
        let handle = Self {
            enabled: toggle_rx,
            resolve: Arc::new(move |provider| {
                let providers = providers.clone();
                Box::pin(async move {
                    providers
                        .get(provider.as_str())
                        .await
                        .map(Arc::new)
                        .map_err(AgentError::from)
                })
            }),
            credential_status: Arc::new(move |provider| {
                credential_pool.credential_status(&provider)
            }),
            config: config.watch(),
        };
        (handle, toggle_tx)
    }
}

impl<P> AutoApproval<P> {
    /// Constructs a handle with custom provider-resolution and credential-check closures.
    #[cfg(test)]
    pub(crate) fn new(
        config: &ConfigOwner,
        resolve: impl Fn(ProviderId) -> ResolveProviderFuture<P> + Send + Sync + 'static,
        has_credentials: impl Fn(ProviderId) -> bool + Send + Sync + 'static,
    ) -> (Self, watch::Sender<bool>) {
        let (toggle_tx, toggle_rx) = watch::channel(false);
        let handle = Self {
            enabled: toggle_rx,
            resolve: Arc::new(resolve),
            credential_status: Arc::new(move |provider| {
                if has_credentials(provider.clone()) {
                    CredentialStatus::Available
                } else {
                    missing_credential_status(&provider)
                }
            }),
            config: config.watch(),
        };
        (handle, toggle_tx)
    }

    pub(crate) fn for_children(&self) -> ChildAutoApproval {
        ChildAutoApproval {
            enabled: self.enabled.clone(),
            credential_status: Arc::clone(&self.credential_status),
            config: self.config.clone(),
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        *self.enabled.borrow()
    }

    pub(crate) fn credential_status(&self, provider: ProviderId) -> CredentialStatus {
        (self.credential_status)(provider)
    }

    /// Computes initial `(auto_approval, error)` for `/clear` from the live config.
    pub(super) fn initial_for_live(&self) -> (bool, Option<AgentError>) {
        let state = self.config.borrow().clone();
        resolve_initial_auto_approval(&state.saved, |provider| self.credential_status(provider))
    }

    fn current_decision_model(&self) -> Option<ModelId> {
        self.config.borrow().saved.decision_model.clone()
    }
}

impl<P: Provider + Send + Sync + 'static> ReviewResolver for AutoApproval<P> {
    type Provider = P;

    fn decision_model(&self) -> Option<ModelId> {
        self.current_decision_model()
    }

    fn resolve_provider(&self, provider: ProviderId) -> ResolveProviderFuture<Self::Provider> {
        (self.resolve)(provider)
    }
}

/// Top-of-loop review synchronization: runs `recheck` over all `gated_calls()`, starts automated
/// reviews for remaining `Manual` calls when Auto Approval is enabled, and syncs active review
/// tasks whenever the `Session` has changed since `last_review_session`.
pub(super) fn sync_top<P: Provider + Send + Sync + 'static>(
    live: &mut LiveSession,
    env: &LoopEnv,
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
            && let Some(applied) = prompt_decisions::recheck(live, env.rules.as_ref())
        {
            applied.settle(live, work, call);
        }
        if auto_approval.is_some_and(AutoApproval::is_enabled) {
            begin_reviews(live);
        }
    }
    if let Some(auto) = auto_approval {
        reviews.sync_with_permissions(live.session(), env.rules.reader(), auto);
    }
    *last_review_session = Some(live.session().clone());
}

/// Starts a review of each waiting `Manual` call, except an Unsandboxed Request: the Decision
/// Model never rules on one, so it stays `Manual` for the user.
fn begin_reviews(live: &mut LiveSession) {
    let ids: Vec<ItemId> = live
        .session()
        .gated_calls()
        .into_iter()
        .filter(|tool| tool.awaits_review())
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
    ruling: Ruling,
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
        Ruling::Approve => prompt_decisions::decide_with(
            live,
            &[item_id],
            &prompt_decisions::Settlement::Approve(Approver::Model),
            rules,
        ),
        Ruling::Deny(reason) => prompt_decisions::decide_with(
            live,
            &[item_id],
            &prompt_decisions::Settlement::Deny(Denial::Model(reason)),
            rules,
        ),
        Ruling::Escalate(reason) => {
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
) -> bool {
    if enabled {
        let Some((auto, model)) =
            auto_approval.and_then(|auto| auto.current_decision_model().map(|model| (auto, model)))
        else {
            live.record_rejection(Rejection::AutoApprovalUnavailable(
                "set decision_model to use auto approval".into(),
            ));
            return false;
        };
        let status = auto.credential_status(model.provider());
        if let Readiness::Blocked(hint) = status.readiness(model.provider().as_str()) {
            live.record_rejection(Rejection::AutoApprovalUnavailable(hint.to_owned()));
            return false;
        }
    }
    apply_auto_approval_change(live, toggle, enabled, "auto approval turned off")
}

/// Applies the Saved Defaults' Auto Approval choice on `/reload`: a valid `true` turns it on, a
/// `false` turns it off, and an invalid `true` reports why while staying off.
pub(super) fn apply_on_reload<P>(
    live: &mut LiveSession,
    auto_approval: Option<&AutoApproval<P>>,
    toggle: Option<&watch::Sender<bool>>,
) {
    let Some(auto) = auto_approval else {
        return;
    };
    let (desired, error) = auto.initial_for_live();
    if let Some(error) = error {
        send_error(live, error);
    }
    if live.session().auto_approval() != desired {
        let _ = apply_auto_approval_change(live, toggle, desired, "auto approval turned off");
    }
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
    let _ = apply_auto_approval_change(live, toggle, false, "decision_model cleared");
}

/// Wakes a child loop when the root's auto-approval toggle changes. Inactive for the root (which
/// owns `auto_approval_toggle`) or when auto-approval is absent; disables itself once the sender
/// closes so a biased `select!` never spins.
pub(super) struct ToggleWatch {
    receiver: Option<watch::Receiver<bool>>,
}

impl ToggleWatch {
    pub(super) fn new<P>(auto_approval: Option<&AutoApproval<P>>, is_owner: bool) -> Self {
        let receiver = if is_owner {
            None
        } else {
            auto_approval.map(|auto| {
                let mut receiver = auto.enabled.clone();
                receiver.borrow_and_update();
                receiver
            })
        };
        Self { receiver }
    }

    pub(super) fn is_active(&self) -> bool {
        self.receiver.is_some()
    }

    pub(super) async fn changed(&mut self) -> bool {
        let Some(receiver) = self.receiver.as_mut() else {
            return std::future::pending().await;
        };
        if receiver.changed().await.is_ok() {
            true
        } else {
            self.receiver = None;
            false
        }
    }
}

/// Reacts on a child loop when the root's auto-approval toggle changes: starts reviews on
/// `Manual` calls when turned on, escalates `Reviewing` calls when turned off, and syncs
/// `Reviews` tasks.
pub(super) fn on_toggle_changed<P: Provider + Send + Sync + 'static>(
    live: &mut LiveSession,
    auto_approval: Option<&AutoApproval<P>>,
    reviews: &mut Reviews,
    last_review_session: &mut Option<Session>,
    rules: &LoopRules,
) {
    let Some(auto) = auto_approval else {
        return;
    };
    if auto.is_enabled() {
        begin_reviews(live);
    } else {
        let reviewing = reviewing_call_ids(live.session());
        if !reviewing.is_empty() {
            let mut draft = live.draft();
            if apply_escalate_reviewing(live, &mut draft, &reviewing, "auto approval turned off") {
                live.commit_or_report(draft);
            }
        }
    }
    reviews.sync_with_permissions(live.session(), rules.reader(), auto);
    *last_review_session = Some(live.session().clone());
}

fn reviewing_call_ids(session: &Session) -> Vec<ItemId> {
    session
        .gated_calls()
        .into_iter()
        .filter(|tool| tool.is_reviewing())
        .map(ToolItem::id)
        .collect()
}

fn apply_escalate_reviewing(
    live: &mut LiveSession,
    draft: &mut SessionDraft,
    reviewing: &[ItemId],
    escalate_reason: &str,
) -> bool {
    if reviewing.is_empty() {
        return true;
    }
    let reason = ReviewReason::from_model_text(escalate_reason);
    for &id in reviewing {
        if let Err(err) = draft.apply_decider(|s| s.escalate_review(id, reason.clone())) {
            send_error(live, AgentError::from(err));
            return false;
        }
    }
    true
}

fn apply_auto_approval_change(
    live: &mut LiveSession,
    toggle: Option<&watch::Sender<bool>>,
    enabled: bool,
    escalate_reason: &str,
) -> bool {
    let reviewing = if enabled {
        Vec::new()
    } else {
        reviewing_call_ids(live.session())
    };
    let mut draft = live.draft();
    if let Err(err) = draft.apply_decider(|s| s.set_auto_approval(enabled)) {
        send_error(live, AgentError::Other(err.to_string()));
        return false;
    }
    if !apply_escalate_reviewing(live, &mut draft, &reviewing, escalate_reason) {
        return false;
    }
    live.commit_or_report(draft);
    if let Some(toggle) = toggle {
        toggle.send_replace(enabled);
    }
    true
}
