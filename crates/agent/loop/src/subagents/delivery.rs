//! Delivering a message to a Subagent. `begin_delivery` answers at once: the message was sent to a
//! running loop (one the loop ends without reading is held), started a new Assignment, is held for
//! one, or is refused. A held message settles later through a `ChildEvent::MessageSettled`, so a
//! caller that is main's own loop never waits on a confirmation it sends itself. A caller that is
//! a tool call in its own task uses `deliver_waiting`: each held message owns who waits for it,
//! and the coordinator answers that call directly, or drops the message if the call is gone.

use super::state::{ActiveChild, ChildHandoff, HandedBack, Settled, SubagentState};
use super::{
    ChildEvent, CoordinatorConfig, LaunchContext, Reply, Request, StopStatus, SubagentHandle,
    closed,
};
use crate::child_settings::ChildSettings;
use crate::child_settings::resolve_definition;
use crate::command::Command;
use miso_core::protocol::AgentError;
use miso_core::protocol::{Message, RequestId};
use miso_core::types::Session;
use miso_core::types::event::Rejection;
use miso_session::SharedReplies;
use miso_session::{SessionStore, SessionStoreError};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use uuid::Uuid;

/// What `begin_delivery` answers at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// The message was sent to a running loop; one the loop ends without reading is held.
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
    /// It was sent to a running loop; one the loop ends without reading is held.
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

impl Confirmation {
    /// Whether main's log holds the result: imported, and the flush of main's log succeeded.
    pub(crate) fn of<E>(imported: bool, flushed: &Result<(), E>) -> Self {
        if imported && flushed.is_ok() {
            Self::Imported
        } else {
            Self::Failed
        }
    }
}

/// How a held message ended: `Ok` when a new Assignment opened on it.
pub(crate) type Settlement = Result<(), Rejection>;

/// Where the answer to a message goes.
pub(super) enum Answer {
    /// `begin_delivery` hears at once, `Held` included: a `MessageSettled` event follows.
    AtOnce(oneshot::Sender<Delivery>),
    /// `deliver_waiting` hears once the message is taken or refused.
    OnceSettled(oneshot::Sender<Result<Received, Rejection>>),
}

impl Answer {
    fn send(self, received: Result<Received, Rejection>) {
        match self {
            Self::AtOnce(reply) => {
                let _ = reply.send(match received {
                    Ok(Received::Steered) => Delivery::Steered,
                    Ok(Received::Started) => Delivery::Started,
                    Err(reason) => Delivery::Refused(reason),
                });
            }
            Self::OnceSettled(reply) => {
                let _ = reply.send(received);
            }
        }
    }

    pub(super) fn refuse(self, reason: Rejection) {
        self.send(Err(reason));
    }

    /// Whether its caller has stopped waiting.
    fn is_closed(&self) -> bool {
        match self {
            Self::AtOnce(reply) => reply.is_closed(),
            Self::OnceSettled(reply) => reply.is_closed(),
        }
    }
}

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
    /// Hands `message` to the coordinator at once, without waiting for its answer, so a caller can
    /// order the hand-over against its other requests and wait for the answer afterwards.
    pub(crate) fn begin_delivery(&self, id: Uuid, message: Message) -> oneshot::Receiver<Delivery> {
        let (tx, rx) = oneshot::channel();
        // A coordinator that is gone drops the request and its sender: the answer reads as closed.
        let _ = self
            .tx
            .send(Request::Deliver(id, message, Answer::AtOnce(tx)));
        rx
    }

    /// Waits for the answer to a `begin_delivery` and reports how the message settled. A held
    /// message is reported by the coordinator when it settles.
    pub(crate) async fn report_answer(
        &self,
        message_id: RequestId,
        answer: oneshot::Receiver<Delivery>,
    ) {
        if let Some(outcome) = answered(answer).await.settlement() {
            self.report(message_id, outcome);
        }
    }

    /// Tells main's loop, through the Child Event channel, what became of a message it delivered.
    pub(crate) fn report(&self, message_id: RequestId, outcome: Settlement) {
        let (parent, events) = &self.events;
        if let Some(events) = events.upgrade() {
            let _ = events.send(ChildEvent::MessageSettled {
                delegating_session_id: *parent,
                message_id,
                outcome,
            });
        }
    }

    /// Like `begin_delivery`, but a held message is waited for, so the answer is never `Held`. Dropping
    /// this future drops the message too, unless the Subagent has taken it.
    pub(crate) async fn deliver_waiting(
        &self,
        id: Uuid,
        message: Message,
    ) -> Result<Received, Rejection> {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .tx
            .send(Request::Deliver(id, message, Answer::OnceSettled(tx)));
        rx.await
            .unwrap_or_else(|_| Err(Rejection::DeliveryFailed(closed().to_string())))
    }
}

/// The answer to a delivery sent with `begin_delivery`.
pub(crate) async fn answered(answer: oneshot::Receiver<Delivery>) -> Delivery {
    answer
        .await
        .unwrap_or_else(|_| Delivery::Refused(Rejection::DeliveryFailed(closed().to_string())))
}

/// A message for a Subagent's next Assignment.
struct Held {
    message: Message,
    /// Who waits for its answer. With nobody, a `MessageSettled` event tells main.
    answer: Option<Answer>,
    /// Held before the loop read anything: a message the loop hands back goes after it.
    early: bool,
}

impl Held {
    fn new(message: Message, answer: Option<Answer>) -> Self {
        Self {
            message,
            answer,
            early: false,
        }
    }

    /// Whether its caller has stopped waiting, so it must not be delivered: a cancelled call's
    /// message is sent again by its retry.
    fn is_abandoned(&self) -> bool {
        self.answer.as_ref().is_some_and(Answer::is_closed)
    }
}

/// The messages a restart opens an Assignment on, each owed an answer. Any left when it is
/// dropped, as when a restart panics, are refused, so nobody waits for ever.
pub(super) struct HeldMessages {
    parent: Uuid,
    events: mpsc::UnboundedSender<ChildEvent>,
    held: Vec<Held>,
}

impl HeldMessages {
    pub(super) fn messages(&self) -> impl Iterator<Item = &Message> {
        self.held.iter().map(|held| &held.message)
    }

    /// Drops the messages whose caller has stopped waiting, as `confirm` does.
    pub(super) fn drop_abandoned(&mut self) {
        self.held.retain(|held| !held.is_abandoned());
    }

    pub(super) fn settle(mut self, outcome: Settlement) {
        self.send(&outcome);
    }

    fn send(&mut self, outcome: &Settlement) {
        for Held {
            message, answer, ..
        } in std::mem::take(&mut self.held)
        {
            match answer {
                Some(answer) => answer.send(outcome.clone().map(|()| Received::Started)),
                None => {
                    let _ = self.events.send(ChildEvent::MessageSettled {
                        delegating_session_id: self.parent,
                        message_id: message.id,
                        outcome: outcome.clone(),
                    });
                }
            }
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
    pub(super) messages: HeldMessages,
    /// Resolved from the Agent Definition as it is now.
    pub(super) settings: ChildSettings,
    pub(super) commands: mpsc::UnboundedReceiver<Command>,
    pub(super) handoff: ChildHandoff,
}

/// What the coordinator does next with a message.
pub(super) enum Step {
    Done,
    /// The Subagent is not known here: read the store, then deliver again.
    Lookup(Message, Answer),
    Restart(Box<Restart>),
}

/// What the coordinator keeps for delivery: messages held for a Subagent's next Assignment, and
/// the latest launch context, which survives a drain so a message can still start an Assignment.
pub(super) struct Deliveries {
    parent: Uuid,
    events: mpsc::UnboundedSender<ChildEvent>,
    held: HashMap<Uuid, Vec<Held>>,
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

    fn hold(&mut self, id: Uuid, message: Message, answer: Answer) {
        let answer = match answer {
            Answer::AtOnce(reply) => {
                let _ = reply.send(Delivery::Held);
                None
            }
            waiting @ Answer::OnceSettled(_) => Some(waiting),
        };
        self.held
            .entry(id)
            .or_default()
            .push(Held::new(message, answer));
    }

    /// Holds what a loop handed back unread: after what was held before it read anything, ahead
    /// of what was held once it stopped.
    pub(super) fn hand_back(&mut self, id: Uuid, messages: Vec<Message>) {
        if !messages.is_empty() {
            let held = self.held.entry(id).or_default();
            let at = held
                .iter()
                .position(|held| !held.early)
                .unwrap_or(held.len());
            held.splice(at..at, messages.into_iter().map(|m| Held::new(m, None)));
        }
    }

    fn held_messages(&self, held: Vec<Held>) -> HeldMessages {
        HeldMessages {
            parent: self.parent,
            events: self.events.clone(),
            held,
        }
    }

    /// Refuses every message held for `id`.
    pub(super) fn refuse_held(&mut self, id: Uuid, reason: Rejection) {
        if let Some(held) = self.held.remove(&id) {
            self.held_messages(held).settle(Err(reason));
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
        answer: Answer,
    ) -> Step {
        let rejection = if message.text.trim().is_empty() {
            Some(Rejection::Blank)
        } else {
            (!miso_core::input_limits::input_fits(&message.text)).then_some(Rejection::TooLarge)
        };
        if let Some(reason) = rejection {
            answer.refuse(reason);
            return Step::Done;
        }
        match states.get(&id) {
            // A loop that has stopped reading never takes it: it is held for the next one.
            Some(SubagentState::Running(child))
                if child.servicing.load(Ordering::SeqCst)
                    && child
                        .commands
                        .send(Command::Deliver(message.clone()))
                        .is_ok() =>
            {
                // Whatever is held now was held before the loop read anything.
                for held in self.held.get_mut(&id).into_iter().flatten() {
                    held.early = true;
                }
                answer.send(Ok(Received::Steered));
                Step::Done
            }
            Some(SubagentState::Running(_) | SubagentState::Ending(_)) => {
                self.hold(id, message, answer);
                Step::Done
            }
            Some(SubagentState::Idle(_)) => {
                let held = vec![Held::new(message, Some(answer))];
                self.begin_restart(states, config, id, held)
                    .map_or(Step::Done, Step::Restart)
            }
            None => Step::Lookup(message, answer),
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
        let mut held = self.held.remove(&id)?;
        // A call that is gone has no message to send.
        held.retain(|held| !held.is_abandoned());
        if held.is_empty() {
            return None;
        }
        self.begin_restart(states, config, id, held)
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
        Ok(resolve_definition(
            definition,
            &context.settings,
            &context.mode,
            &context.instructions,
            &context.tools,
        ))
    }

    /// Takes the slot of idle Subagent `id` and builds the restart. If it cannot start, the
    /// messages are refused and it stays idle.
    fn begin_restart(
        &self,
        states: &mut HashMap<Uuid, SubagentState>,
        config: &CoordinatorConfig,
        id: Uuid,
        held: Vec<Held>,
    ) -> Option<Box<Restart>> {
        let messages = self.held_messages(held);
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
            Err(reason) => {
                messages.settle(Err(reason));
                return None;
            }
        };
        let Some(SubagentState::Idle(settled)) = states.remove(&id) else {
            return None;
        };
        let (commands_tx, commands) = mpsc::unbounded_channel();
        // Not read until the new Assignment is open: a message sent before then is held.
        // review-decision: a message held while this restart opens waits until the Assignment it
        // opens has ended, and the user's reply waits with it: handing it to the loop once it
        // serves needs a new path from the restart task to the coordinator. Main's `subagent`
        // message tool makes the window reachable (two message calls for one idle Subagent in one
        // response, or two attached Clients at once), so the `message` tool description tells the
        // model to send one message per Subagent per response. Reconsider if steering in this
        // window becomes required, or if a restart's reopen or provider resolve becomes slow.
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
            start: Vec::new(),
        };
        Some(Box::new(Restart {
            id,
            settled,
            messages,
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

/// What the store holds for an id the coordinator did not know: the settled Subagent, `None` when
/// there is no such Subagent, or why its record could not be read.
type Found = Result<Option<Settled>, String>;

pub(super) enum Lookup {
    Stop(Uuid, Reply<StopStatus>, Found),
    Deliver(Uuid, Message, Answer, Found),
}

/// The settled Subagent `id` of root `parent` as its log says, if it is one.
pub(super) async fn read_settled(store: SessionStore, parent: Uuid, id: Uuid) -> Found {
    let record = match tokio::task::spawn_blocking(move || store.read_child(parent, id)).await {
        Ok(Ok(record)) => record,
        Ok(Err(SessionStoreError::NotFound { .. })) => return Ok(None),
        Ok(Err(error)) => return Err(error.to_string()),
        // The coordinator logs a panic; its text is not for the caller.
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(error) => return Err(error.to_string()),
    };
    let settled = record
        .session
        .delegation()
        .filter(|metadata| metadata.delegating_session_id == parent)
        .and_then(|metadata| {
            Some(Settled {
                outcome: metadata.outcome().cloned()?,
                breakdown: None,
                replies: SharedReplies::default(),
                definition: metadata.definition.clone(),
            })
        });
    Ok(settled)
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
        Step::Lookup(message, answer) => {
            let (store, parent) = (config.store.clone(), config.delegating_session_id);
            lookups.spawn(async move {
                Lookup::Deliver(id, message, answer, read_settled(store, parent, id).await)
            });
        }
    }
}
