//! Delivering a message to a Subagent. `deliver` answers at once: the message steered a running
//! loop, started a new Assignment, is held for one, or is refused. A held message settles later
//! through a `ChildEvent::MessageSettled`, so a caller that is main's own loop never waits on a
//! confirmation it sends itself. A caller that is a tool call in its own task uses
//! `deliver_waiting`, and main's loop hands it the settlement.

use super::state::{ActiveChild, ChildHandoff, HandedBack, Settled, SubagentState};
use super::{
    ChildEvent, CoordinatorConfig, LaunchContext, Reply, Request, StopStatus, SubagentHandle,
    closed,
};
use crate::agent::definitions::ChildSettings;
use crate::agent::live_session::SharedReplies;
use crate::agent::protocol::AgentError;
use crate::agent::protocol::{Command, Message, RequestId};
use crate::agent::types::Session;
use crate::agent::types::event::Rejection;
use crate::session_store::SessionStore;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use uuid::Uuid;

/// What `deliver` answers at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// A running loop took the message into its current Assignment.
    Steered,
    /// An idle Subagent opened its next Assignment on the message.
    Started,
    /// The message waits for the Subagent's next Assignment: a `MessageSettled` event follows.
    Held,
    Refused(Rejection),
}

/// How a message was taken, once it is no longer held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Received {
    /// A running loop took it into its current Assignment.
    Steered,
    /// An idle Subagent opened its next Assignment on it.
    Started,
}

/// What main did with a finished Subagent's result. Main says so only after its own log holds
/// the result, so no Assignment opens before the previous one is recorded there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirmation {
    /// The result is imported and flushed to main's log.
    Imported,
    /// The result could not be imported, or main's log could not be written.
    Failed,
}

/// How a held message ended: `Ok` when a new Assignment opened on it.
pub(crate) type Settlement = Result<(), Rejection>;

/// Calls of `deliver_waiting` still waiting for a held message, by Subagent and message.
pub(super) type Waiting = Arc<Mutex<HashMap<(Uuid, RequestId), oneshot::Sender<Settlement>>>>;

impl Delivery {
    /// How a delivery ends, or `None` for a held message: the coordinator reports that one itself.
    fn settlement(self) -> Option<Settlement> {
        match self {
            Self::Steered | Self::Started => Some(Ok(())),
            Self::Refused(reason) => Some(Err(reason)),
            Self::Held => None,
        }
    }
}

impl SubagentHandle {
    /// Delivers `message` to Subagent `id` and answers at once: it steered a running loop, started
    /// the next Assignment, is held for one (a `MessageSettled` event follows) or is refused.
    pub async fn deliver(&self, id: Uuid, message: Message) -> Delivery {
        answered(self.send_delivery(id, message)).await
    }

    /// Hands `message` to the coordinator at once, without waiting for its answer, so a caller can
    /// order the hand-over against its other requests and wait for the answer afterwards.
    pub fn send_delivery(&self, id: Uuid, message: Message) -> oneshot::Receiver<Delivery> {
        let (tx, rx) = oneshot::channel();
        // A coordinator that is gone drops the request and its sender: the answer reads as closed.
        let _ = self.tx.send(Request::Deliver(id, message, tx));
        rx
    }

    /// Waits for the answer to a `send_delivery` and reports how the message settled. A held
    /// message is reported by the coordinator when it settles.
    pub async fn report_answer(
        &self,
        child: Uuid,
        message_id: RequestId,
        answer: oneshot::Receiver<Delivery>,
    ) {
        if let Some(outcome) = answered(answer).await.settlement() {
            self.report(child, message_id, outcome);
        }
    }

    /// Tells main's loop, through the Child Event channel, what became of a message it delivered
    /// to Subagent `child`.
    pub fn report(&self, child: Uuid, message_id: RequestId, outcome: Settlement) {
        let (parent, events) = &self.events;
        if let Some(events) = events.upgrade() {
            let _ = events.send(ChildEvent::MessageSettled {
                delegating_session_id: *parent,
                child_session_id: child,
                message_id,
                outcome,
            });
        }
    }

    /// Like `deliver`, but a held message is waited for, so the answer is never `Held`. The wait
    /// ends when main's loop hands over the settlement (`message_settled`) or when this future is
    /// dropped, which forgets the wait.
    pub async fn deliver_waiting(&self, id: Uuid, message: Message) -> Result<Received, Rejection> {
        let key = (id, message.id);
        let (settle, settled) = oneshot::channel();
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, settle);
        let _forget = Forget(&self.waiting, key);
        match self.deliver(id, message).await {
            Delivery::Steered => Ok(Received::Steered),
            Delivery::Started => Ok(Received::Started),
            Delivery::Refused(reason) => Err(reason),
            Delivery::Held => match settled.await {
                Ok(settlement) => settlement.map(|()| Received::Started),
                Err(_) => Err(Rejection::DeliveryFailed(closed().to_string())),
            },
        }
    }

    /// Hands what became of a held message to the call waiting for it, if one waits. Main's loop
    /// calls this for each `MessageSettled` event it takes.
    pub fn message_settled(&self, child: Uuid, message_id: RequestId, outcome: Settlement) {
        let waiter = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(child, message_id));
        if let Some(waiter) = waiter {
            let _ = waiter.send(outcome);
        }
    }
}

/// The answer to a delivery sent with `send_delivery`.
async fn answered(answer: oneshot::Receiver<Delivery>) -> Delivery {
    answer
        .await
        .unwrap_or_else(|_| Delivery::Refused(Rejection::DeliveryFailed(closed().to_string())))
}

/// Removes a wait when its call ends, settled or not, so a cancelled call leaves none behind.
struct Forget<'a>(&'a Waiting, (Uuid, RequestId));

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1);
    }
}

/// Who learns how a restart went.
pub(super) enum Awaiting {
    /// The caller of `deliver`, still waiting for its answer.
    Caller(oneshot::Sender<Delivery>),
    /// Messages that were held: each settles through a Child Event.
    Events(HeldMessages),
}

impl Awaiting {
    /// Whether nobody is left to tell, so the restart should not open an Assignment.
    pub(super) fn is_abandoned(&self) -> bool {
        matches!(self, Self::Caller(reply) if reply.is_closed())
    }

    pub(super) fn settle(self, outcome: Settlement) {
        match self {
            Self::Caller(reply) => {
                let _ = reply.send(match outcome {
                    Ok(()) => Delivery::Started,
                    Err(reason) => Delivery::Refused(reason),
                });
            }
            Self::Events(held) => held.settle(outcome),
        }
    }
}

/// Held messages whose settlement is still owed. One dropped unsettled, as when a restart panics,
/// is refused, so a call waiting on it never hangs. A dropped `Caller` needs no such care: its
/// closed reply already reads as a refusal.
pub(super) struct HeldMessages {
    parent: Uuid,
    child: Uuid,
    events: mpsc::UnboundedSender<ChildEvent>,
    ids: Vec<RequestId>,
}

impl HeldMessages {
    fn settle(mut self, outcome: Settlement) {
        self.send(&outcome);
    }

    fn send(&mut self, outcome: &Settlement) {
        for message_id in std::mem::take(&mut self.ids) {
            let _ = self.events.send(ChildEvent::MessageSettled {
                delegating_session_id: self.parent,
                child_session_id: self.child,
                message_id,
                outcome: outcome.clone(),
            });
        }
    }
}

impl Drop for HeldMessages {
    fn drop(&mut self) {
        self.send(&Err(Rejection::DeliveryFailed(
            "the Subagent's restart failed".into(),
        )));
    }
}

/// Everything a restart task needs, decided by the coordinator before the task starts.
pub(super) struct Restart {
    pub(super) id: Uuid,
    /// What the Subagent was before: given back if the restart fails before an Assignment opens.
    pub(super) settled: Settled,
    pub(super) messages: Vec<Message>,
    pub(super) awaiting: Awaiting,
    /// Resolved from the Agent Definition as it is now.
    pub(super) settings: ChildSettings,
    pub(super) commands: mpsc::UnboundedReceiver<Command>,
    pub(super) handoff: ChildHandoff,
}

/// What the coordinator does next with a message.
pub(super) enum Step {
    Done,
    /// The Subagent is not known here: read the store, then deliver again.
    Lookup(Message, oneshot::Sender<Delivery>),
    Restart(Box<Restart>),
}

/// What the coordinator keeps for delivery: messages held for a Subagent's next Assignment, and
/// the latest launch context, which survives a drain so a message can still start an Assignment.
pub(super) struct Deliveries {
    parent: Uuid,
    events: mpsc::UnboundedSender<ChildEvent>,
    held: HashMap<Uuid, Vec<Message>>,
    context: Option<LaunchContext>,
}

impl Deliveries {
    pub(super) fn new(parent: Uuid, events: mpsc::UnboundedSender<ChildEvent>) -> Self {
        Self {
            parent,
            events,
            held: HashMap::new(),
            context: None,
        }
    }

    pub(super) fn set_context(&mut self, context: LaunchContext) {
        self.context = Some(context);
    }

    pub(super) fn hold_all(&mut self, id: Uuid, messages: Vec<Message>) {
        if !messages.is_empty() {
            self.held.entry(id).or_default().extend(messages);
        }
    }

    fn awaiting_events(&self, child: Uuid, messages: &[Message]) -> Awaiting {
        Awaiting::Events(HeldMessages {
            parent: self.parent,
            child,
            events: self.events.clone(),
            ids: messages.iter().map(|message| message.id).collect(),
        })
    }

    /// Refuses every message held for `id`.
    pub(super) fn refuse_held(&mut self, id: Uuid, reason: Rejection) {
        if let Some(messages) = self.held.remove(&id) {
            self.awaiting_events(id, &messages).settle(Err(reason));
        }
    }

    /// A drain ends every Assignment: nothing held may wait for one. A Subagent still waiting for
    /// main's confirmation stays so: only a confirmation turns it idle.
    pub(super) fn drained(&mut self) {
        let ids: Vec<Uuid> = self.held.keys().copied().collect();
        for id in ids {
            self.refuse_held(id, Rejection::ChildNotWaiting);
        }
    }

    /// Decides what becomes of `message` for Subagent `id`.
    pub(super) fn deliver(
        &mut self,
        states: &mut HashMap<Uuid, SubagentState>,
        config: &CoordinatorConfig,
        id: Uuid,
        message: Message,
        reply: oneshot::Sender<Delivery>,
    ) -> Step {
        let refuse = |reply: oneshot::Sender<Delivery>, reason| {
            let _ = reply.send(Delivery::Refused(reason));
            Step::Done
        };
        if message.text.trim().is_empty() {
            return refuse(reply, Rejection::Blank);
        }
        if !crate::input_limits::input_fits(&message.text) {
            return refuse(reply, Rejection::TooLarge);
        }
        match states.get(&id) {
            Some(SubagentState::Running(child)) => {
                // A loop that has stopped reading never takes it: it is held for the next one.
                let steered = child.servicing.load(Ordering::SeqCst)
                    && child
                        .commands
                        .send(Command::Deliver(message.clone()))
                        .is_ok();
                let answer = if steered {
                    Delivery::Steered
                } else {
                    self.hold_all(id, vec![message]);
                    Delivery::Held
                };
                let _ = reply.send(answer);
                Step::Done
            }
            Some(SubagentState::Ending(_)) => {
                self.hold_all(id, vec![message]);
                let _ = reply.send(Delivery::Held);
                Step::Done
            }
            Some(SubagentState::Idle(_)) => {
                let awaiting = Awaiting::Caller(reply);
                match self.begin_restart(states, config, id, vec![message], awaiting) {
                    Ok(restart) => Step::Restart(restart),
                    Err((reason, awaiting)) => {
                        awaiting.settle(Err(reason));
                        Step::Done
                    }
                }
            }
            None => Step::Lookup(message, reply),
        }
    }

    /// Main has imported and flushed a finished Subagent's result, or could not. Held messages
    /// either open its next Assignment now or are refused.
    pub(super) fn confirm(
        &mut self,
        states: &mut HashMap<Uuid, SubagentState>,
        config: &CoordinatorConfig,
        id: Uuid,
        confirmation: Confirmation,
    ) -> Option<Box<Restart>> {
        let settled = match states.remove(&id) {
            Some(SubagentState::Ending(settled)) => settled,
            Some(other) => {
                states.insert(id, other);
                return None;
            }
            None => return None,
        };
        states.insert(id, SubagentState::Idle(settled));
        if confirmation == Confirmation::Failed {
            self.refuse_held(id, Rejection::ChildNotWaiting);
            return None;
        }
        let messages = self.held.remove(&id).filter(|held| !held.is_empty())?;
        let awaiting = self.awaiting_events(id, &messages);
        match self.begin_restart(states, config, id, messages, awaiting) {
            Ok(restart) => Some(restart),
            Err((reason, awaiting)) => {
                awaiting.settle(Err(reason));
                None
            }
        }
    }

    /// The Agent Definition as it is now, resolved against the latest launch context, or why the
    /// Subagent cannot start.
    fn settings_for(
        &self,
        config: &CoordinatorConfig,
        others_holding_slots: usize,
        settled: &Settled,
    ) -> Result<ChildSettings, Rejection> {
        if others_holding_slots >= config.max_concurrent {
            return Err(Rejection::SubagentLimit(config.max_concurrent));
        }
        let definition = config
            .catalog
            .get(&settled.definition)
            .ok_or_else(|| Rejection::DefinitionMissing(settled.definition.clone()))?;
        let context = self.context.as_ref().ok_or_else(|| {
            Rejection::DeliveryFailed(
                "no turn has started yet, so there is no launch context".into(),
            )
        })?;
        Ok(definition.resolve(
            &context.settings,
            &context.mode,
            &context.instructions,
            &context.tools,
        ))
    }

    /// Takes the slot of idle Subagent `id` and builds the restart. A refusal leaves it idle.
    fn begin_restart(
        &self,
        states: &mut HashMap<Uuid, SubagentState>,
        config: &CoordinatorConfig,
        id: Uuid,
        messages: Vec<Message>,
        awaiting: Awaiting,
    ) -> Result<Box<Restart>, (Rejection, Awaiting)> {
        let others = states
            .iter()
            .filter(|(other, state)| **other != id && state.holds_slot())
            .count();
        let settings = match states.get(&id) {
            Some(SubagentState::Idle(settled)) => self.settings_for(config, others, settled),
            _ => Err(Rejection::UnknownSession),
        };
        let settings = match settings {
            Ok(settings) => settings,
            Err(reason) => return Err((reason, awaiting)),
        };
        let Some(SubagentState::Idle(settled)) = states.remove(&id) else {
            return Err((Rejection::UnknownSession, awaiting));
        };
        let (commands_tx, commands) = mpsc::unbounded_channel();
        // Not read until the new Assignment is open: a message sent before then is held.
        let servicing = Arc::new(AtomicBool::new(false));
        states.insert(
            id,
            SubagentState::Running(ActiveChild {
                commands: commands_tx,
                servicing: servicing.clone(),
                replies: settled.replies.clone(),
                definition: settled.definition.clone(),
            }),
        );
        let handoff = ChildHandoff {
            servicing,
            replies: settled.replies.clone(),
            handed_back: Arc::default(),
        };
        Ok(Box::new(Restart {
            id,
            settled,
            messages,
            awaiting,
            settings,
            commands,
            handoff,
        }))
    }
}

/// How a child's task ended.
pub(super) enum End {
    /// Its loop ran and ended with this result.
    Ended(Box<Result<Session, AgentError>>),
    /// A restart opened no Assignment: the Subagent is as it was.
    Unchanged(Settled),
    /// It never started, or was stopped before it did: nothing of it remains.
    Gone,
}

/// A child's task, ended, and the messages it handed back unread.
pub(super) struct TaskEnd {
    pub(super) id: Uuid,
    pub(super) end: End,
    pub(super) handed_back: Vec<Message>,
}

impl TaskEnd {
    /// A task's end; a panic is a failed child.
    pub(super) fn ended(
        id: Uuid,
        end: Result<End, Box<dyn std::any::Any + Send>>,
        handed_back: &HandedBack,
    ) -> Self {
        Self {
            id,
            end: end.unwrap_or_else(|_| {
                End::Ended(Box::new(Err(AgentError::Other(
                    "child task panicked".into(),
                ))))
            }),
            handed_back: take_handed_back(handed_back),
        }
    }
}

pub(super) fn take_handed_back(handed_back: &HandedBack) -> Vec<Message> {
    std::mem::take(
        &mut *handed_back
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// What a store lookup for an id the coordinator did not know found.
pub(super) enum Lookup {
    Stop(Uuid, Reply<StopStatus>, Option<Settled>),
    Deliver(Uuid, Message, oneshot::Sender<Delivery>, Option<Settled>),
}

/// The settled Subagent `id` of root `parent` as its log says, if it is one.
pub(super) async fn read_settled(store: SessionStore, parent: Uuid, id: Uuid) -> Option<Settled> {
    let record = tokio::task::spawn_blocking(move || store.read_child(parent, id))
        .await
        .ok()?
        .ok()?;
    let metadata = record.session.delegation()?;
    (metadata.delegating_session_id == parent).then_some(())?;
    Some(Settled {
        outcome: metadata.outcome().cloned()?,
        replies: SharedReplies::default(),
        definition: metadata.definition.clone(),
    })
}

/// Carries out what delivery decided: read the store, or queue a restart for after this turn of
/// the coordinator loop.
pub(super) fn follow(
    step: Step,
    id: Uuid,
    config: &CoordinatorConfig,
    lookups: &mut JoinSet<Lookup>,
    restarts: &mut Vec<Restart>,
) {
    match step {
        Step::Done => {}
        Step::Restart(restart) => restarts.push(*restart),
        Step::Lookup(message, reply) => {
            let (store, parent) = (config.store.clone(), config.delegating_session_id);
            lookups.spawn(async move {
                Lookup::Deliver(id, message, reply, read_settled(store, parent, id).await)
            });
        }
    }
}
