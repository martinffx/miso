//! Launching one Subagent's loop: the child's Live Session, its task, and the root's followed copy.

#[cfg(test)]
use super::ChildFlushers;
use super::delivery::{Awaiting, Restart};
use super::state::Settled;
use super::{ChildEvent, ChildHandoff, Reply, SpawnReceipt};
use crate::agent::agent_loop::ChildAutoApproval;
use crate::agent::live_session::LiveSession;
use crate::agent::live_session::attach::{Attachment, ChildFeeds, FeedHandle, Lagged, Start};
use crate::agent::protocol::{AgentError, Command, Message};
use crate::agent::replica::Replica;
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::types::event::{Rejection, SessionDraft};
use crate::agent::types::{Session, UserMessage};
use crate::config::ToolLimits;
use crate::identity::Same;
use crate::provider::trait_def::Provider;
use crate::session_store::SessionStore;
use crate::tool::SharedAdmission;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;
use uuid::Uuid;

/// What every loop this coordinator starts is wired to: shared by a first launch and a restart.
pub(super) struct LaunchWiring<F> {
    pub(super) parent: Uuid,
    pub(super) resolve: Arc<F>,
    pub(super) store: SessionStore,
    pub(super) limits: ToolLimits,
    pub(super) admission: SharedAdmission,
    pub(super) shell_rules: ShellPermissions,
    pub(super) models: crate::model_catalog::ModelCatalog,
    pub(super) auto_approval: Option<ChildAutoApproval>,
    /// The root's Client Environment, handed to every child loop.
    pub(super) env: crate::project::ClientEnv,
    pub(super) events: mpsc::UnboundedSender<ChildEvent>,
    pub(super) feeds: ChildFeeds,
    #[cfg(test)]
    pub(super) flushers: ChildFlushers,
}

impl<F> Clone for LaunchWiring<F> {
    fn clone(&self) -> Self {
        Self {
            parent: self.parent,
            resolve: Arc::clone(&self.resolve),
            store: self.store.clone(),
            limits: self.limits.clone(),
            admission: self.admission.clone(),
            shell_rules: self.shell_rules.clone(),
            models: self.models.clone(),
            auto_approval: self.auto_approval.clone(),
            env: self.env.clone(),
            events: self.events.clone(),
            feeds: self.feeds.clone(),
            #[cfg(test)]
            flushers: self.flushers.clone(),
        }
    }
}

pub(super) async fn launch<P, F, Fut>(
    session: Session,
    receipt: SpawnReceipt,
    settings: crate::agent::definitions::ChildSettings,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut reply: Reply<SpawnReceipt>,
    handoff: ChildHandoff,
    wiring: LaunchWiring<F>,
) -> Option<Result<Session, AgentError>>
where
    P: Provider + Send + Sync + 'static,
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
{
    let provider = tokio::select! {
        biased;
        _ = reply.closed() => return None,
        _ = commands.recv() => { let _ = reply.send(Err(AgentError::Other("child launch cancelled".into()))); return None; }
        result = (wiring.resolve)(settings.call_settings.model.provider().to_string()) => match result { Ok(provider) => provider, Err(error) => { let _ = reply.send(Err(error)); return None; } }
    };
    // Session creation and the first persist are blocking std::fs calls; this task
    // already runs off the coordinator's own loop, but still shouldn't tie up a
    // tokio worker thread for disk I/O.
    let first_session = session.clone();
    let store = wiring.store.clone();
    let prepared =
        tokio::task::spawn_blocking(move || LiveSession::start_child(store, first_session)).await;
    let mut live = match prepared {
        Ok(Ok(started)) => started,
        Ok(Err(error)) => {
            let _ = reply.send(Err(AgentError::Other(error.to_string())));
            return None;
        }
        Err(join_error) => {
            let _ = reply.send(Err(AgentError::Other(join_error.to_string())));
            return None;
        }
    };
    let feed = wiring.register(&live);
    if reply.send(Ok(receipt)).is_err() {
        // Settle through the Live Session and drop it on the blocking pool: its Drop syncs the
        // log, so the outcome is on disk before the root imports it. A failed write is only
        // logged (ADR-0011), so the outcome stays Cancelled.
        let settled = live.change(|draft| {
            draft.apply_decider(|s| {
                s.settle_delegation(crate::agent::types::RunOutcome::Cancelled {
                    incomplete_response: String::new(),
                })
            })
        });
        if let Err(error) = settled {
            return Some(Err(AgentError::Other(error.to_string())));
        }
        let session = live.session().clone();
        return Some(
            tokio::task::spawn_blocking(move || {
                drop(live);
                session
            })
            .await
            .map_err(|join_error| AgentError::Other(join_error.to_string())),
        );
    }
    Some(run_loop(live, feed, provider, settings, commands, handoff, &wiring).await)
}

impl<F> LaunchWiring<F> {
    /// Makes a child's Feed findable and, in tests, its log writer flushable.
    fn register(&self, live: &LiveSession) -> FeedHandle {
        let feed = live.feed_handle();
        self.feeds.insert(live.session().id(), feed.clone());
        #[cfg(test)]
        self.flushers.lock().unwrap().push(live.flush_handle());
        feed
    }
}

/// How a restart ended.
pub(super) struct RestartEnd {
    pub(super) result: Option<Result<Session, AgentError>>,
    /// Set when no Assignment opened: the Subagent is as it was before.
    pub(super) unchanged: Option<Settled>,
}

/// Opens the idle Subagent's next Assignment on `restart.messages` and runs its loop. Everything
/// that can refuse the message happens before the Assignment opens, so a refusal leaves the
/// Subagent as it was.
pub(super) async fn restart<P, F, Fut>(restart: Restart, wiring: LaunchWiring<F>) -> RestartEnd
where
    P: Provider + Send + Sync + 'static,
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
{
    let Restart {
        id,
        settled,
        messages,
        awaiting,
        mut settings,
        mut commands,
        handoff,
    } = restart;
    let unchanged = |awaiting: Awaiting, settled, reason| {
        awaiting.settle(id, Err(reason));
        RestartEnd {
            result: None,
            unchanged: Some(settled),
        }
    };
    let (store, parent) = (wiring.store.clone(), wiring.parent);
    let reopened =
        tokio::task::spawn_blocking(move || LiveSession::reopen_child(store, parent, id)).await;
    let mut live = match reopened {
        Ok(Ok(live)) => live,
        Ok(Err(error)) => {
            return unchanged(
                awaiting,
                settled,
                Rejection::DeliveryFailed(error.to_string()),
            );
        }
        Err(error) => {
            return unchanged(
                awaiting,
                settled,
                Rejection::DeliveryFailed(error.to_string()),
            );
        }
    };
    // It runs on the Model it launched with, whatever the root uses now.
    if let Some(launched) = live
        .session()
        .delegation()
        .and_then(|d| Some((d.model.clone()?, d.reasoning_effort)))
    {
        (
            settings.call_settings.model,
            settings.call_settings.reasoning_effort,
        ) = launched;
    }
    let provider = tokio::select! {
        biased;
        _ = commands.recv() => None,
        result = (wiring.resolve)(settings.call_settings.model.provider().to_string()) => Some(result),
    };
    let provider = match provider {
        Some(Ok(provider)) if !awaiting.is_abandoned() => provider,
        other => {
            let reason = match other {
                Some(Err(error)) => Rejection::DeliveryFailed(error.to_string()),
                _ => {
                    Rejection::DeliveryFailed("the Subagent was stopped before it restarted".into())
                }
            };
            live.close().await;
            return unchanged(awaiting, settled, reason);
        }
    };
    let mut draft = live.draft();
    if let Err(error) = open_assignment(&mut draft, &messages) {
        live.close().await;
        return unchanged(awaiting, settled, Rejection::DeliveryFailed(error));
    }
    live.commit_or_report(draft);
    let feed = wiring.register(&live);
    handoff.servicing.store(true, Ordering::SeqCst);
    awaiting.settle(id, Ok(()));
    let result = run_loop(live, feed, provider, settings, commands, handoff, &wiring).await;
    RestartEnd {
        result: Some(result),
        unchanged: None,
    }
}

/// Opens the next Assignment with one Pending User Turn that holds every message, so the loop
/// reads any `@file` in them before it asks the model.
fn open_assignment(draft: &mut SessionDraft, messages: &[Message]) -> Result<(), String> {
    let (first, rest) = messages
        .split_first()
        .ok_or("there is no message to start on")?;
    let failed = |error: &dyn std::fmt::Display| error.to_string();
    draft
        .apply_decider(|s| s.open_assignment())
        .map_err(|e| failed(&e))?;
    let turn = draft
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(first.text.clone())))
        .map_err(|e| failed(&e))?;
    for message in rest {
        draft
            .apply_decider(|s| s.append_to_user_turn(turn, UserMessage::new(message.text.clone())))
            .map_err(|e| failed(&e))?;
    }
    Ok(())
}

/// Runs a child's loop on `live` and forwards what it publishes, until it ends.
async fn run_loop<P, F, Fut>(
    live: LiveSession,
    feed: FeedHandle,
    provider: Arc<P>,
    settings: crate::agent::definitions::ChildSettings,
    commands: mpsc::UnboundedReceiver<Command>,
    handoff: ChildHandoff,
    wiring: &LaunchWiring<F>,
) -> Result<Session, AgentError>
where
    P: Provider + Send + Sync + 'static,
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
{
    let mut live = live;
    let (parent, events) = (wiring.parent, &wiring.events);
    let (remember_tx, mut remember_rx) = mpsc::unbounded_channel();
    // The child writes each settled reply into the index its coordinator already holds, so a
    // retry through the root is answered for the child's whole life.
    live.share_replies(handoff.replies.clone());
    let auto_approval = wiring.auto_approval.clone().map(|child| {
        let resolve = Arc::clone(&wiring.resolve);
        child.into_auto_approval(move |kind| {
            let resolve = Arc::clone(&resolve);
            Box::pin(async move { resolve(kind.as_str().to_owned()).await.map(Arc::new) })
        })
    });
    let task = crate::agent::agent_loop::child_task_with_handoff(
        commands,
        provider,
        live,
        settings,
        wiring.limits.clone(),
        wiring.admission.clone(),
        wiring.shell_rules.clone(),
        wiring.models.clone(),
        Some(remember_tx),
        Some(handoff),
        auto_approval,
        wiring.env.clone(),
    );
    // The root's copy of the child is folded from the child's Feed, as a Client's is. Following
    // starts before the task is first polled, so the copy begins at the child's first Session.
    let mut follower = ChildFollower::attach(feed).await;
    if let Some(follower) = &follower {
        let _ = events.send(ChildEvent::Session {
            delegating_session_id: parent,
            session: follower.replica.session().clone(),
        });
    }
    tokio::pin!(task);
    let result = loop {
        tokio::select! {
            result = &mut task => break result,
            moved = async { follower.as_mut().expect("guarded").next().await }, if follower.is_some() => {
                match moved {
                    Some(session) => {
                        let _ = events.send(ChildEvent::Session { delegating_session_id: parent, session });
                    }
                    // The Feed ended: the child's Live Session is gone, so its task is finishing.
                    None => follower = None,
                }
            }
            Some(rules) = remember_rx.recv() => {
                let _ = events.send(ChildEvent::RememberRules { delegating_session_id: parent, rules });
            }
        }
    };
    // The terminal Finished event carries the final Session, which supersedes any version still
    // unforwarded here.
    while let Ok(rules) = remember_rx.try_recv() {
        let _ = events.send(ChildEvent::RememberRules {
            delegating_session_id: parent,
            rules,
        });
    }
    result
}

/// A child's Feed followed as a Replica. A burst of updates between two looks folds into one
/// version, so every wake costs the root one `put_child`.
struct ChildFollower {
    feed: FeedHandle,
    updates: Attachment,
    replica: Replica,
}

impl ChildFollower {
    /// Starts from a Snapshot of the child; `None` when the Feed cannot be followed, in which case
    /// the root hears of the child only through `Finished`.
    async fn attach(feed: FeedHandle) -> Option<Self> {
        let (updates, replica) = Self::start(&feed).await?;
        Some(Self {
            feed,
            updates,
            replica,
        })
    }

    /// An attachment and the Replica of its Snapshot. A Feed attached with no seq always starts
    /// from a Snapshot, so a start from lines is not one this can follow.
    async fn start(feed: &FeedHandle) -> Option<(Attachment, Replica)> {
        let updates = match feed.attach(None).await {
            Ok(updates) => updates,
            Err(error) => {
                tracing::warn!(%error, "a child's feed could not be followed");
                return None;
            }
        };
        let Start::Snapshot { seq, session } = &updates.start else {
            tracing::error!("a child's feed started from lines, not a Snapshot");
            return None;
        };
        let replica = Replica::new(*seq, (**session).clone());
        Some((updates, replica))
    }

    /// Attaches again for a Snapshot; false when the Feed cannot be followed any more.
    async fn resync(&mut self) -> bool {
        match Self::start(&self.feed).await {
            Some((updates, replica)) => {
                self.updates = updates;
                self.replica = replica;
                true
            }
            None => false,
        }
    }

    /// Waits until the Feed changes the copy, folding whatever else is already waiting, and returns
    /// it. `None` once the Feed has ended (the child's Live Session is gone) or cannot be followed.
    async fn next(&mut self) -> Option<Session> {
        use futures::FutureExt;
        loop {
            let before = self.replica.session().clone();
            let mut step = self.updates.recv().await;
            loop {
                let folded = match step {
                    Ok(Some(update)) => self.replica.apply(&update).is_ok() || self.resync().await,
                    // A gap: only a Snapshot closes it.
                    Err(Lagged(_)) => self.resync().await,
                    Ok(None) => {
                        return Some(self.replica.session().clone()).filter(|s| !s.same(&before));
                    }
                };
                if !folded {
                    return None;
                }
                match tokio::task::coop::unconstrained(self.updates.recv()).now_or_never() {
                    Some(next) => step = next,
                    None => break,
                }
            }
            if !self.replica.session().same(&before) {
                return Some(self.replica.session().clone());
            }
        }
    }
}
