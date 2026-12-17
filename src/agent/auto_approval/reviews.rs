//! Concurrent automated-review IO edge with per-call tickets and timeout.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::task::{AbortHandle, JoinSet};

use super::{ReviewRequest, Ruling, review_decision_request, review_projection};
use crate::agent::projection::PromptProjection;
use crate::agent::protocol::AgentError;
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::types::{CallSettings, ItemId, ReviewReason, Session};
use crate::config::{ModelId, ProviderKind};
use crate::project::ClientEnv;
use crate::provider::trait_def::Provider;
use crate::provider::types::{CallPurpose, CallScope, ModelEndpoint, ProviderEvent};
use uuid::Uuid;

/// Maximum time allowed for a single decision-model stream after provider resolution.
pub(crate) const REVIEW_TIMEOUT: Duration = Duration::from_secs(30);

/// Monotonically increasing identifier assigned to one spawned automated-review task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ReviewTicket(u64);

/// Result yielded by a completed automated-review task.
pub(crate) type ReviewOutcome = (ItemId, ReviewTicket, Ruling);

/// Future returned when resolving a `ProviderKind` for automated review.
pub(crate) type ResolveProviderFuture<P> =
    Pin<Box<dyn Future<Output = Result<Arc<P>, AgentError>> + Send>>;

/// Dependency boundary supplying the configured decision model and provider resolution.
pub(crate) trait ReviewResolver {
    type Provider: Provider + Send + Sync + 'static;

    fn decision_model(&self) -> Option<ModelId>;

    fn resolve_provider(&self, kind: ProviderKind) -> ResolveProviderFuture<Self::Provider>;
}

struct ActiveReview {
    ticket: ReviewTicket,
    abort_handle: AbortHandle,
}

/// Manages concurrent automated-review tasks keyed by waiting tool `ItemId`.
pub(crate) struct Reviews {
    tasks: JoinSet<ReviewOutcome>,
    active: HashMap<ItemId, ActiveReview>,
    next_ticket: u64,
    timeout: Duration,
    /// Where reviews run: the Session's Workspace Root and Client Environment.
    scope: CallScope,
}

impl Default for Reviews {
    fn default() -> Self {
        Self::new()
    }
}

impl Reviews {
    pub(crate) fn new() -> Self {
        Self::with_timeout(REVIEW_TIMEOUT)
    }

    /// Reviews that run in `workspace_root` with `env`.
    pub(crate) fn for_workspace(workspace_root: PathBuf, env: ClientEnv) -> Self {
        Self {
            scope: CallScope {
                session_id: Uuid::nil(),
                workspace_root,
                env,
                purpose: CallPurpose::Review,
            },
            ..Self::new()
        }
    }

    pub(crate) fn with_timeout(timeout: Duration) -> Self {
        Self {
            tasks: JoinSet::new(),
            active: HashMap::new(),
            next_ticket: 0,
            timeout,
            scope: CallScope {
                session_id: Uuid::nil(),
                workspace_root: PathBuf::new(),
                env: ClientEnv::default(),
                purpose: CallPurpose::Review,
            },
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub(crate) fn is_current(&self, id: ItemId, ticket: ReviewTicket) -> bool {
        self.active
            .get(&id)
            .is_some_and(|active| active.ticket == ticket)
    }

    pub(crate) fn ticket(&self, id: ItemId) -> Option<ReviewTicket> {
        self.active.get(&id).map(|active| active.ticket)
    }

    fn allocate_ticket(&mut self) -> ReviewTicket {
        self.next_ticket += 1;
        ReviewTicket(self.next_ticket)
    }

    pub(crate) fn sync_with_permissions<R: ReviewResolver>(
        &mut self,
        session: &Session,
        permissions: Option<&ShellPermissions>,
        resolver: &R,
    ) {
        let reviewing_ids: Vec<ItemId> = session
            .gated_calls()
            .into_iter()
            .filter(|item| item.is_reviewing())
            .map(|item| item.id())
            .collect();
        let reviewing_set: HashSet<ItemId> = reviewing_ids.iter().copied().collect();

        self.active.retain(|id, active| {
            if reviewing_set.contains(id) {
                true
            } else {
                active.abort_handle.abort();
                false
            }
        });

        let scope = self.scope.with(session.id(), CallPurpose::Review);
        for id in reviewing_ids {
            if self.active.contains_key(&id) {
                continue;
            }
            let Some(request) =
                ReviewRequest::from_session_with_permissions(session, id, permissions)
            else {
                continue;
            };
            let projection = review_projection(&request);
            let ticket = self.allocate_ticket();
            let decision = resolver.decision_model().map(|model| {
                let resolve_provider = resolver.resolve_provider(model.provider());
                (model, resolve_provider)
            });
            let timeout = self.timeout;
            let scope = scope.clone();
            let abort_handle = self.tasks.spawn(async move {
                let ruling = evaluate_review(scope, request, projection, decision, timeout).await;
                (id, ticket, ruling)
            });
            self.active.insert(
                id,
                ActiveReview {
                    ticket,
                    abort_handle,
                },
            );
        }
    }

    pub(crate) async fn next(&mut self) -> ReviewOutcome {
        loop {
            let Some(joined) = self.tasks.join_next().await else {
                return std::future::pending().await;
            };
            match joined {
                Ok((id, ticket, ruling)) => {
                    if self.is_current(id, ticket) {
                        self.active.remove(&id);
                    }
                    return (id, ticket, ruling);
                }
                Err(err) if err.is_cancelled() => continue,
                Err(err) => {
                    let panicked = self
                        .active
                        .iter()
                        .find(|(_, active)| active.abort_handle.id() == err.id())
                        .map(|(&id, active)| (id, active.ticket));
                    if let Some((id, ticket)) = panicked {
                        self.active.remove(&id);
                        return (
                            id,
                            ticket,
                            Ruling::Escalate(ReviewReason::from_model_text("review task panicked")),
                        );
                    }
                }
            }
        }
    }
}

async fn evaluate_review<P: Provider + Send + Sync + 'static>(
    scope: CallScope,
    request: ReviewRequest,
    projection: PromptProjection,
    decision: Option<(ModelId, ResolveProviderFuture<P>)>,
    timeout: Duration,
) -> Ruling {
    let Some((model, resolve_provider)) = decision else {
        return Ruling::Escalate(ReviewReason::from_model_text(
            "decision_model is not configured",
        ));
    };

    let provider = match resolve_provider.await {
        Ok(provider) => provider,
        Err(err) => return Ruling::Escalate(ReviewReason::from_model_text(&err.to_string())),
    };

    match tokio::time::timeout(
        timeout,
        collect_ruling(&*provider, &scope, &request, &projection, model),
    )
    .await
    {
        Ok(ruling) => ruling,
        Err(_) => Ruling::Escalate(ReviewReason::from_model_text("decision model timed out")),
    }
}

async fn collect_ruling<P: Provider + Send + Sync>(
    provider: &P,
    scope: &CallScope,
    request: &ReviewRequest,
    projection: &PromptProjection,
    model: ModelId,
) -> Ruling {
    if provider.model_endpoint(model.model()).await == ModelEndpoint::Decisions {
        return match provider
            .decide(model.model(), &review_decision_request(request))
            .await
        {
            Ok(answers) => Ruling::from_answers(&answers),
            Err(err) => Ruling::Escalate(ReviewReason::from_model_text(&err.to_string())),
        };
    }
    let settings = CallSettings {
        model,
        reasoning_effort: None,
    };
    let mut stream = provider.stream(scope, projection, &settings).await;
    let mut text = String::new();
    while let Some(event) = stream.next().await {
        match event {
            ProviderEvent::TextDelta(delta) => text.push_str(&delta),
            ProviderEvent::Error(err) => {
                return Ruling::Escalate(ReviewReason::from_model_text(&err.to_string()));
            }
            ProviderEvent::Done { .. } => return Ruling::parse(&text),
            ProviderEvent::ReasoningSummaryDelta { .. }
            | ProviderEvent::ReasoningTextDelta { .. }
            | ProviderEvent::ReasoningStarted { .. }
            | ProviderEvent::ReasoningDone(_)
            | ProviderEvent::Usage(_)
            | ProviderEvent::ToolCallStarted { .. }
            | ProviderEvent::ToolCallArgumentsDelta { .. }
            | ProviderEvent::ToolCallArgumentsDone { .. } => {}
        }
    }
    Ruling::Escalate(ReviewReason::from_model_text(
        "decision model stream ended before completion",
    ))
}

#[cfg(test)]
mod tests;
