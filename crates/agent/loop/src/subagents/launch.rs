//! Launching one Subagent's loop: the child's Live Session, its task, and the root's followed copy.

#[cfg(test)]
use super::ChildFlushers;
use super::delivery::{End, HeldMessages, Restart};
use super::{ChildEvent, ChildHandoff, CoordinatorConfig, Reply, SpawnReceipt};
use crate::agent_loop::{accept_message, queue_message};
use crate::child_settings::ChildSettings;
use crate::command::Command;
use miso_core::acp::AcpClient;
use miso_core::definitions::AgentCatalog;
use miso_core::identity::Same;
use miso_core::protocol::{AgentError, Message, ReplySender, Sender};
use miso_core::provider::trait_def::Provider;
use miso_core::providers::SharedProviders;
use miso_core::replica::Replica;
use miso_core::types::event::{Rejection, SessionDraft};
use miso_core::types::{LiveChange, RunOutcome, Session, SessionRuntime};
use miso_session::LiveSession;
use miso_session::{Attachment, ChildFeeds, FeedHandle, Lagged, Start};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;
use uuid::Uuid;

/// What every loop this coordinator starts is wired to: shared by a first launch and a restart.
pub(super) struct LaunchWiring<P> {
    pub(super) config: Arc<CoordinatorConfig>,
    pub(super) providers: SharedProviders<P>,
    pub(super) events: mpsc::UnboundedSender<ChildEvent>,
    pub(super) feeds: ChildFeeds,
    #[cfg(test)]
    pub(super) flushers: ChildFlushers,
}

enum Driver<P> {
    Native(P),
    Acp {
        client: Box<dyn AcpClient>,
        prompt: Option<String>,
    },
}

impl<P> LaunchWiring<P> {
    async fn start(
        &self,
        settings: &ChildSettings,
        session: &Session,
        first: bool,
    ) -> Result<Driver<P>, AgentError> {
        let model = &settings.call_settings.model;
        let config = &self.config;
        let resume = match session.runtime() {
            SessionRuntime::Native => None,
            SessionRuntime::Acp { session_id, .. } => Some(session_id),
        };
        let Some(start) = self.providers.start_acp_child(
            model,
            config.store.origin().workspace_root(),
            &config.env,
            resume,
        ) else {
            if resume.is_some() {
                return Err(AgentError::Config(format!(
                    "Restore the ACP profile {} to reopen this Subagent",
                    model.provider()
                )));
            }
            return Ok(Driver::Native(self.providers.get(model.provider()).await?));
        };
        if !first && resume.is_none() {
            return Err(AgentError::Config(
                "A native Subagent cannot switch to ACP".into(),
            ));
        }
        let child = session
            .delegation()
            .ok_or_else(|| AgentError::Config("Missing Subagent Assignment".into()))?;
        let definition = config
            .catalog
            .get(&child.definition)
            .ok_or_else(|| AgentError::Config("Subagent definition missing".into()))?;
        let prompt = settings.external_prompt(definition, &child.assignment.text)?;
        Ok(Driver::Acp {
            client: start.await?,
            prompt: first.then_some(prompt),
        })
    }
}

pub(super) async fn launch<P>(
    session: Session,
    receipt: SpawnReceipt,
    settings: ChildSettings,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut reply: Reply<SpawnReceipt>,
    handoff: ChildHandoff,
    wiring: Arc<LaunchWiring<P>>,
) -> End
where
    P: Provider + Send + Sync + 'static,
{
    let provider = tokio::select! {
        biased;
        _ = reply.closed() => return End::Gone,
        _ = commands.recv() => { let _ = reply.send(Err(AgentError::Other("child launch cancelled".into()))); return End::Gone; }
        result = wiring.start(&settings, &session, true) => match result {
            Ok(driver) => driver,
            Err(error) => { let _ = reply.send(Err(error)); return End::Gone; }
        }
    };
    // Session creation and the first persist are blocking std::fs calls; this task
    // already runs off the coordinator's own loop, but still shouldn't tie up a
    // tokio worker thread for disk I/O.
    // Logged from the start, so a crash before its first call still says which Mode it runs in.
    let mut first_session = SessionDraft::new(session);
    if let Driver::Acp { client, .. } = &provider {
        let conversation = client.conversation();
        if let Err(error) = first_session.apply_decider(|s| {
            s.bind_acp(
                settings.call_settings.model.provider(),
                conversation.session_id.clone(),
            )
        }) {
            let _ = reply.send(Err(AgentError::Other(error.to_string())));
            return End::Gone;
        }
        first_session.emit(LiveChange::RuntimeCapabilities(Some(Arc::new(
            conversation.capabilities.clone(),
        ))));
    }
    first_session.apply_certain_decider(|s| s.record_mode(settings.mode.id()));
    let (first_session, _, _) = first_session.into_parts();
    let store = wiring.config.store.clone();
    let prepared =
        tokio::task::spawn_blocking(move || LiveSession::start_child(store, first_session)).await;
    let live = match prepared {
        Ok(Ok(started)) => started,
        Ok(Err(error)) => {
            let _ = reply.send(Err(AgentError::Other(error.to_string())));
            return End::Gone;
        }
        Err(join_error) => {
            let _ = reply.send(Err(AgentError::Other(join_error.to_string())));
            return End::Gone;
        }
    };
    let feed = wiring.register(&live);
    if reply.send(Ok(receipt)).is_err() {
        return settle(live, |_| RunOutcome::Cancelled {
            incomplete_response: String::new(),
        })
        .await;
    }
    End::Ended(Box::new(
        run_loop(live, feed, provider, settings, commands, handoff, &wiring).await,
    ))
}

impl<P> LaunchWiring<P> {
    /// Makes a child's Feed findable and announces it to the root and, in tests, makes its log
    /// writer flushable.
    fn register(&self, live: &LiveSession) -> FeedHandle {
        let feed = live.feed_handle();
        self.feeds.insert(live.session().id(), feed.clone());
        let _ = self.events.send(ChildEvent::Started {
            delegating_session_id: self.config.delegating_session_id,
            session: live.session().clone(),
        });
        #[cfg(test)]
        self.flushers.lock().unwrap().push(live.flush_handle());
        feed
    }
}

/// Opens the idle Subagent's next Assignment on `restart.messages` and runs its loop. Everything
/// that can refuse the first message happens before the Assignment opens, so a refusal leaves the
/// Subagent as it was.
pub(super) async fn restart<P>(restart: Restart, wiring: Arc<LaunchWiring<P>>) -> End
where
    P: Provider + Send + Sync + 'static,
{
    let Restart {
        id,
        settled,
        mut messages,
        mut settings,
        mut commands,
        mut handoff,
    } = restart;
    let unchanged = |messages: HeldMessages, settled, reason| {
        messages.settle(Err(reason));
        End::Unchanged(settled)
    };
    let mut live = match reopen(&wiring, id).await {
        Ok(live) => live,
        Err(error) => return unchanged(messages, settled, Rejection::DeliveryFailed(error)),
    };
    keep_launched_model(&live, &mut settings);
    let provider = provider_unless_stopped(&wiring, &settings, live.session(), &mut commands).await;
    messages.drop_abandoned();
    let provider = match provider {
        Ok(Ok(provider)) => provider,
        other => {
            let reason = match other {
                Ok(Err(error)) => Rejection::DeliveryFailed(error.to_string()),
                _ => {
                    Rejection::DeliveryFailed("the Subagent was stopped before it restarted".into())
                }
            };
            let _ = live.close().await;
            return unchanged(messages, settled, reason);
        }
    };
    if let Driver::Acp { client, .. } = &provider {
        live.change(|draft| {
            draft.emit(LiveChange::RuntimeCapabilities(Some(Arc::new(
                client.conversation().capabilities.clone(),
            ))));
        });
    }
    let catalog = Some(&*wiring.config.catalog);
    // The user's commands are not queued as input: the loop runs them before it reads anything.
    // Texts and commands held together are not kept in arrival order: the texts open the
    // Assignment, and the commands run at the loop's first look.
    let (commands_held, texts): (Vec<&Message>, Vec<&Message>) = messages
        .messages()
        .partition(|message| matches!(message.from, Sender::UserShellCall));
    if commands_held.is_empty() && texts.is_empty() {
        let _ = live.close().await;
        return unchanged(
            messages,
            settled,
            Rejection::DeliveryFailed("there is no message to start on".into()),
        );
    }
    let (first, later) = match texts.split_first() {
        Some((first, later)) => (Some(*first), later),
        None => (None, &texts[..]),
    };
    if let Err(error) = open_assignment(&mut live, first, catalog, settings.mode.id()) {
        let _ = live.close().await;
        return unchanged(messages, settled, Rejection::DeliveryFailed(error));
    }
    if let Some(breakdown) = settled.breakdown {
        live.change(|draft| draft.live_mut().set_context_breakdown(breakdown));
    }
    handoff.start = commands_held.into_iter().cloned().collect();
    // Each further message is a request of its own, so a crash between two leaves the first
    // delivered and the second not.
    let later = later
        .iter()
        .try_for_each(|message| accept_message(&mut live, message, catalog).map(drop));
    if let Err(error) = later {
        let _ = live.close().await;
        messages.settle(Ok(()));
        return End::Ended(Box::new(Err(error)));
    }
    let feed = wiring.register(&live);
    handoff.servicing.store(true, Ordering::SeqCst);
    messages.settle(Ok(()));
    End::Ended(Box::new(
        run_loop(live, feed, provider, settings, commands, handoff, &wiring).await,
    ))
}

/// Starts the loop of `child` again on the Assignment a stop of Miso left open. With no `settings`
/// (its Agent Definition or Mode is gone), or with its log or provider unavailable, it settles
/// Interrupted instead, which the root imports as any finished Subagent's result.
pub(super) async fn continue_assignment<P>(
    child: Session,
    settings: Option<ChildSettings>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    handoff: ChildHandoff,
    wiring: Arc<LaunchWiring<P>>,
) -> End
where
    P: Provider + Send + Sync + 'static,
{
    let id = child.id();
    let mut live = match reopen(&wiring, id).await {
        Ok(live) => live,
        Err(error) => {
            tracing::warn!(child = %id, %error, "a Subagent could not be continued");
            let mut settled = SessionDraft::new(child);
            settled.apply_certain_decider(|s| s.end_assignment(s.interrupted_outcome()));
            let (settled, _, _) = settled.into_parts();
            return End::Ended(Box::new(Ok(settled)));
        }
    };
    // Before anything slow or that settles it, so that no update goes unfollowed.
    let feed = wiring.register(&live);
    // ACP has no receipt for the last prompt. Recovery normally settles this
    // before launch. Never retry an uncertain Assignment through another runtime.
    if matches!(child.runtime(), SessionRuntime::Acp { .. }) {
        return settle(live, Session::interrupted_outcome).await;
    }
    let Some(mut settings) = settings else {
        tracing::warn!(child = %id, "a Subagent's definition or Mode is gone");
        return settle(live, Session::interrupted_outcome).await;
    };
    keep_launched_model(&live, &mut settings);
    let provider =
        match provider_unless_stopped(&wiring, &settings, live.session(), &mut commands).await {
            Ok(Ok(provider)) => provider,
            Ok(Err(error)) => {
                tracing::warn!(child = %id, %error, "a Subagent's provider is not available");
                return settle(live, Session::interrupted_outcome).await;
            }
            // Closed, or its coordinator is gone: it has run nothing, so its Assignment stays open.
            Err(Some(Command::Shutdown) | None) => {
                let _ = live.close().await;
                return End::Gone;
            }
            Err(Some(_)) => {
                live.change(|draft| draft.apply_certain_decider(Session::record_stop));
                return settle(live, |session| RunOutcome::Cancelled {
                    incomplete_response: session.partial_response(),
                })
                .await;
            }
        };
    handoff.servicing.store(true, Ordering::SeqCst);
    End::Ended(Box::new(
        run_loop(live, feed, provider, settings, commands, handoff, &wiring).await,
    ))
}

async fn reopen<P>(wiring: &LaunchWiring<P>, id: Uuid) -> Result<LiveSession, String> {
    let (store, parent) = (
        wiring.config.store.clone(),
        wiring.config.delegating_session_id,
    );
    tokio::task::spawn_blocking(move || LiveSession::reopen_child(store, parent, id))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// A Subagent runs on the Model it launched with, whatever the root uses now.
fn keep_launched_model(live: &LiveSession, settings: &mut ChildSettings) {
    if let Some(launched) = live
        .session()
        .delegation()
        .and_then(|d| Some((d.model.clone()?, d.reasoning_effort)))
    {
        (
            settings.call_settings.model,
            settings.call_settings.reasoning_effort,
        ) = launched;
    } else if let SessionRuntime::Acp { provider, .. } = live.session().runtime() {
        settings.call_settings.model =
            miso_core::config::ModelId::from_legacy(provider.clone(), "default");
    }
}

/// The provider of `settings`, or what arrived first while it resolved: a command, or `None` for
/// a closed channel.
async fn provider_unless_stopped<P: Provider + Send + Sync + 'static>(
    wiring: &LaunchWiring<P>,
    settings: &ChildSettings,
    session: &Session,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<Result<Driver<P>, AgentError>, Option<Command>> {
    tokio::select! {
        biased;
        command = commands.recv() => Err(command),
        result = wiring.start(settings, session, false) => Ok(result),
    }
}

/// Settles a Subagent that runs no loop, and returns once its log holds the outcome.
async fn settle(mut live: LiveSession, outcome: impl FnOnce(&Session) -> RunOutcome) -> End {
    // A failed write is only logged (ADR-0011), so the outcome stands.
    live.change(|draft| {
        let outcome = outcome(draft.session());
        draft.apply_certain_decider(|s| s.end_assignment(outcome));
    });
    let session = live.session().clone();
    // Dropped on the blocking pool: its Drop syncs the log, before the root imports the outcome.
    End::Ended(Box::new(
        tokio::task::spawn_blocking(move || {
            drop(live);
            session
        })
        .await
        .map_err(|join_error| AgentError::Other(join_error.to_string())),
    ))
}

/// Opens the next Assignment and takes its first message in the same commit, so the log never
/// holds an Assignment without the message that opened it, or the Mode it runs in. A message the
/// Subagent has already taken opens nothing. With no `first` (a restart for commands alone) the
/// Assignment opens alone: the command is taken, under its own Request ID, when the loop runs it.
fn open_assignment(
    live: &mut LiveSession,
    first: Option<&Message>,
    catalog: Option<&AgentCatalog>,
    mode: &str,
) -> Result<(), String> {
    if let Some(first) = first
        && !live.begin_request(first.id, ReplySender::channel().0)
    {
        return Err("the Subagent already took that message".into());
    }
    let mut draft = live.draft();
    draft
        .apply_decider(|s| s.open_assignment())
        .map_err(|e| e.to_string())?;
    draft.apply_certain_decider(|s| s.record_mode(mode));
    if let Some(first) = first {
        queue_message(&mut draft, first, catalog).map_err(|e| e.to_string())?;
    }
    live.commit_or_report(draft);
    live.finish_request();
    Ok(())
}

/// Runs a child's loop on `live` and forwards what it publishes, until it ends.
async fn run_loop<P>(
    live: LiveSession,
    feed: FeedHandle,
    provider: Driver<P>,
    settings: ChildSettings,
    commands: mpsc::UnboundedReceiver<Command>,
    handoff: ChildHandoff,
    wiring: &LaunchWiring<P>,
) -> Result<Session, AgentError>
where
    P: Provider + Send + Sync + 'static,
{
    let mut live = live;
    let config = &wiring.config;
    let (parent, events) = (config.delegating_session_id, &wiring.events);
    let (remember_tx, mut remember_rx) = mpsc::unbounded_channel();
    // The child writes each settled reply into the index its coordinator already holds, so a
    // retry through the root is answered for the child's whole life.
    live.share_replies(handoff.replies.clone());
    let auto_approval = config
        .auto_approval
        .clone()
        .map(|child| child.into_auto_approval(Arc::clone(&wiring.providers)));
    // Boxed and typed, which keeps the compiler's `Send` proof of the coordinator's tasks within
    // its recursion limit.
    let mut task: Pin<Box<dyn Future<Output = Result<Session, AgentError>> + Send>> = match provider
    {
        Driver::Acp { client, prompt } => Box::pin(crate::agent_loop::external_child(
            commands, client, live, prompt, handoff,
        )),
        Driver::Native(provider) => Box::pin(crate::agent_loop::child_task_with_handoff(
            commands,
            provider,
            live,
            settings,
            config.limits.clone(),
            config.admission.clone(),
            config.shell_rules.clone(),
            config.models.clone(),
            Some(remember_tx),
            Some(handoff),
            auto_approval,
            config.env.clone(),
            Some(Arc::clone(&config.catalog)),
        )),
    };
    // The root's copy of the child is folded from the child's Feed, as a Client's is. Following
    // starts before the task is first polled, so the copy begins at the child's first Session.
    let mut follower = ChildFollower::attach(feed).await;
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
