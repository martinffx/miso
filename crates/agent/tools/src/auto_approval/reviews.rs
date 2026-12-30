//! Concurrent automated-review IO edge with per-call tickets and timeout.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures::StreamExt;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, error::Elapsed, timeout_at};

use super::{ReviewRequest, Ruling, review_decision_request, review_projection};
use miso_core::config::{ModelId, ProviderId};
use miso_core::project::ClientEnv;
use miso_core::projection::PromptProjection;
use miso_core::protocol::AgentError;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{CallPurpose, CallScope, ModelEndpoint, ProviderEvent};
use miso_core::shell_permissions::ShellPermissions;
use miso_core::types::{CallSettings, ItemId, ReviewReason, Session};

/// Maximum time for one attempt at a streamed review, and for its endpoint lookup. A Provider
/// Pause does not count.
pub(crate) const REVIEW_TIMEOUT: Duration = Duration::from_secs(30);

/// Monotonically increasing identifier assigned to one spawned automated-review task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReviewTicket(u64);

/// Result yielded by a completed automated-review task.
pub(crate) type ReviewOutcome = (ItemId, ReviewTicket, Ruling);

/// Future returned when resolving a `ProviderId` for automated review.
pub type ResolveProviderFuture<P> =
    Pin<Box<dyn Future<Output = Result<Arc<P>, AgentError>> + Send>>;

/// Dependency boundary supplying the configured decision model and provider resolution.
pub trait ReviewResolver {
    type Provider: Provider + Send + Sync + 'static;

    fn decision_model(&self) -> Option<ModelId>;

    fn resolve_provider(&self, provider: ProviderId) -> ResolveProviderFuture<Self::Provider>;
}

struct ActiveReview {
    ticket: ReviewTicket,
    abort_handle: AbortHandle,
}

/// Manages concurrent automated-review tasks keyed by waiting tool `ItemId`.
pub struct Reviews {
    tasks: JoinSet<ReviewOutcome>,
    active: HashMap<ItemId, ActiveReview>,
    next_ticket: u64,
    timeout: Duration,
    /// Where reviews run: the Session's Workspace Root and Client Environment.
    workspace_root: PathBuf,
    env: ClientEnv,
}

impl Reviews {
    /// Reviews that run in `workspace_root` with `env`.
    pub fn new(workspace_root: PathBuf, env: ClientEnv) -> Self {
        Self::with_timeout(workspace_root, env, REVIEW_TIMEOUT)
    }

    pub(crate) fn with_timeout(workspace_root: PathBuf, env: ClientEnv, timeout: Duration) -> Self {
        Self {
            tasks: JoinSet::new(),
            active: HashMap::new(),
            next_ticket: 0,
            timeout,
            workspace_root,
            env,
        }
    }

    /// Ends every review and waits until each has dropped its provider stream, so the provider
    /// is not holding one when it is told the Session ended.
    pub async fn stop(&mut self) {
        self.active.clear();
        self.tasks.abort_all();
        while self.tasks.join_next().await.is_some() {}
    }

    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub(crate) fn is_current(&self, id: ItemId, ticket: ReviewTicket) -> bool {
        self.active
            .get(&id)
            .is_some_and(|active| active.ticket == ticket)
    }

    pub fn ticket(&self, id: ItemId) -> Option<ReviewTicket> {
        self.active.get(&id).map(|active| active.ticket)
    }

    fn allocate_ticket(&mut self) -> ReviewTicket {
        self.next_ticket += 1;
        ReviewTicket(self.next_ticket)
    }

    pub fn sync_with_permissions<R: ReviewResolver>(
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
            let scope = CallScope {
                session_id: session.id(),
                workspace_root: self.workspace_root.clone(),
                env: self.env.clone(),
                purpose: CallPurpose::Review,
            };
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

    pub async fn next(&mut self) -> ReviewOutcome {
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

    collect_ruling(&*provider, &scope, &request, &projection, model, timeout)
        .await
        .unwrap_or_else(|_| {
            Ruling::Escalate(ReviewReason::from_model_text("decision model timed out"))
        })
}

/// The deadline of the attempt sent at `retry_at`. This is where the wall clock meets tokio's.
fn deadline_after(retry_at: SystemTime, timeout: Duration) -> Instant {
    let wait = retry_at
        .duration_since(SystemTime::now())
        .unwrap_or_default();
    let now = Instant::now();
    now.checked_add(wait.saturating_add(timeout))
        .unwrap_or(now + timeout)
}

async fn collect_ruling<P: Provider + Send + Sync>(
    provider: &P,
    scope: &CallScope,
    request: &ReviewRequest,
    projection: &PromptProjection,
    model: ModelId,
    timeout: Duration,
) -> Result<Ruling, Elapsed> {
    let endpoint = tokio::time::timeout(timeout, provider.model_endpoint(model.model())).await?;
    if endpoint == ModelEndpoint::Decisions {
        // Not timed here: the provider times each request and may wait out a pause between them.
        return Ok(
            match provider
                .decide(model.model(), &review_decision_request(request))
                .await
            {
                Ok(answers) => Ruling::from_answers(&answers),
                Err(err) => Ruling::Escalate(ReviewReason::from_model_text(&err.to_string())),
            },
        );
    }
    let settings = CallSettings {
        model,
        reasoning_effort: None,
    };
    let mut deadline = Instant::now() + timeout;
    let mut stream = timeout_at(deadline, provider.stream(scope, projection, &settings)).await?;
    let mut text = String::new();
    while let Some(event) = timeout_at(deadline, stream.next()).await? {
        match event {
            ProviderEvent::TextDelta(delta) => text.push_str(&delta),
            ProviderEvent::Error(err) => {
                return Ok(Ruling::Escalate(ReviewReason::from_model_text(
                    &err.to_string(),
                )));
            }
            ProviderEvent::Done { .. } => return Ok(Ruling::parse(&text)),
            ProviderEvent::Paused(pause) => {
                deadline = deadline_after(pause.retry_at.into(), timeout);
            }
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
    Ok(Ruling::Escalate(ReviewReason::from_model_text(
        "decision model stream ended before completion",
    )))
}

#[cfg(test)]
mod tests;
