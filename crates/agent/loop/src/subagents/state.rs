//! What the coordinator knows of each Subagent: one state per id, and how a command meets it.

use super::ChildCommand;
use crate::command::Command;
use miso_core::protocol::{Action, Message, Reply, ReplySender, RequestId};
use miso_core::types::{ContextBreakdown, RunOutcome};
use miso_session::SharedReplies;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc;
use uuid::Uuid;

/// A Subagent as the coordinator holds it. Each variant holds only what its state has, so a
/// running Subagent has no outcome and a settled one has no queue. A running or ending one takes a
/// slot; an idle one does not.
pub(super) enum SubagentState {
    /// A loop works on its Assignment.
    Running(ActiveChild),
    /// Its loop is joined and its result is sent to main, which may not have it in its log yet.
    Ending(Settled),
    /// No loop runs. Its last result is in main's log, or main could not record it
    /// (`Confirmation::Failed`).
    Idle(Settled),
}

/// The messages a loop took off its queue after it stopped reading, handed back so none is lost.
pub(crate) type HandedBack = Arc<Mutex<Vec<Message>>>;

impl SubagentState {
    pub(super) fn is_running(&self) -> bool {
        matches!(self, Self::Running(_))
    }

    /// Whether it counts against the limit: a loop runs, or its result is not yet in main's log.
    pub(super) fn holds_slot(&self) -> bool {
        !matches!(self, Self::Idle(_))
    }

    /// The index of replies the Subagent settled, kept in every state so a same-id retry through
    /// the root gets the original answer.
    pub(super) fn replies(&self) -> &SharedReplies {
        match self {
            Self::Running(child) => &child.replies,
            Self::Ending(settled) | Self::Idle(settled) => &settled.replies,
        }
    }

    /// The reply index and Agent Definition name, which outlive every state.
    pub(super) fn into_parts(self) -> (SharedReplies, String) {
        match self {
            Self::Running(child) => (child.replies, child.definition),
            Self::Ending(settled) | Self::Idle(settled) => (settled.replies, settled.definition),
        }
    }
}

/// A running child: where its loop reads commands, whether it still polls them, and the replies
/// it settled. The flag is cleared when `run_agent_loop` stops serving, before its cleanup and
/// final flush, so a command sent meanwhile is refused rather than queued for a task that will
/// never read it. The replies are shared with the child's Live Session for its whole life.
pub(super) struct ActiveChild {
    pub(super) commands: mpsc::UnboundedSender<Command>,
    pub(super) servicing: Arc<AtomicBool>,
    pub(super) replies: SharedReplies,
    /// The Agent Definition it runs, looked up again when it restarts.
    pub(super) definition: String,
}

impl ActiveChild {
    /// The state of a Subagent that is about to run, the queue its loop reads and its handoff.
    /// Registering it is the reservation: startup and cleanup count. With `serving` false,
    /// nothing is queued for it until its loop is ready: a message is held.
    pub(super) fn register(
        definition: String,
        replies: SharedReplies,
        serving: bool,
    ) -> (
        SubagentState,
        mpsc::UnboundedReceiver<Command>,
        ChildHandoff,
    ) {
        let (commands, receiver) = mpsc::unbounded_channel();
        let servicing = Arc::new(AtomicBool::new(serving));
        let state = SubagentState::Running(Self {
            commands,
            servicing: servicing.clone(),
            replies: replies.clone(),
            definition,
        });
        let handoff = ChildHandoff {
            servicing,
            replies,
            handed_back: HandedBack::default(),
            start: Vec::new(),
        };
        (state, receiver, handoff)
    }
}

/// A Subagent whose loop has ended: its outcome, with the same shared reply index so a same-id
/// retry through the root still gets the child's original answer.
pub(super) struct Settled {
    pub(super) outcome: RunOutcome,
    /// The latest reported call survives between Assignments only in this daemon.
    pub(super) breakdown: Option<Arc<ContextBreakdown>>,
    pub(super) replies: SharedReplies,
    pub(super) definition: String,
}

/// What a child's loop needs from its coordinator: the servicing flag it clears when it stops, and
/// the index it writes each settled reply into, shared with the coordinator.
pub(crate) struct ChildHandoff {
    pub(crate) servicing: Arc<AtomicBool>,
    pub(crate) replies: SharedReplies,
    /// Where a loop that stops reading puts the messages still queued for it.
    pub(crate) handed_back: HandedBack,
    /// The user's commands the restart opened or joined: the loop runs them before it reads
    /// anything.
    pub(crate) start: Vec<Message>,
}

/// Locks a mutex, tolerating a poisoned one: a child's reply index is only ever inserted into or
/// read, never left half-updated, so a panic elsewhere must not take the coordinator down with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The reply a child gave a request it settled, whichever side of exit the child is on.
pub(super) fn settled_reply(
    states: &HashMap<Uuid, SubagentState>,
    id: Uuid,
    request_id: RequestId,
) -> Option<Reply> {
    indexed_reply(states.get(&id)?.replies(), request_id)
}

fn indexed_reply(replies: &SharedReplies, request_id: RequestId) -> Option<Reply> {
    lock(replies).get(&request_id).cloned()
}

/// Passes a request to read Subagent `id` to its loop, if that loop is serving. Whether it did.
pub(super) fn deliver_read(states: &HashMap<Uuid, SubagentState>, id: Uuid, read: Command) -> bool {
    match states.get(&id) {
        Some(SubagentState::Running(child)) if child.servicing.load(Ordering::SeqCst) => {
            child.commands.send(read).is_ok()
        }
        _ => false,
    }
}

/// Answers a command addressed to Subagent `id`: replays a settled reply, hands the command to a
/// serving child, or refuses it. A request settled while this function is looking (before the
/// servicing flag is cleared, or before the queue send fails) is re-read from the shared index and
/// replayed, so a same-id retry never flips an `Accepted` into a `NotWaiting`.
pub(super) fn deliver_child_command(
    states: &HashMap<Uuid, SubagentState>,
    id: Uuid,
    command: Command,
    client_reply: &ReplySender,
) -> ChildCommand {
    let request_id = match &command {
        Command::Request { request_id, .. } => *request_id,
        Command::Shutdown
        | Command::Clear
        | Command::BuildFresh { .. }
        | Command::StartPlan { .. }
        | Command::PlanReviews(_)
        | Command::Read { .. }
        | Command::Lines { .. }
        | Command::Reload(_)
        | Command::Deliver(_) => {
            return ChildCommand::Unknown;
        }
    };
    let Some(state) = states.get(&id) else {
        return ChildCommand::Unknown;
    };
    let replay_or_refuse = |replies: &SharedReplies| match indexed_reply(replies, request_id) {
        Some(original) => {
            client_reply.send(original);
            ChildCommand::Delivered
        }
        None => ChildCommand::NotWaiting,
    };
    // A retry of a request the child already settled is answered with the original reply,
    // whichever side of exit the child is on. The child wrote it into this index as it settled it.
    if let Some(original) = indexed_reply(state.replies(), request_id) {
        client_reply.send(original);
        return ChildCommand::Delivered;
    }
    match state {
        // A child that has stopped serving never reads the queue again. `finish_request` writes a
        // settled reply before `servicing` is cleared, so re-read once before refusing: a request
        // settled in that window is replayed, not refused. A Client's Cancel also queues the
        // coordinator's own reply-less stop: a restart waiting for its provider reads that as a
        // stop, and the Client's own request is never queued, so its reply cannot be lost. A loop
        // that has ended has closed its queue, so the send fails and is ignored.
        SubagentState::Running(child) if !child.servicing.load(Ordering::SeqCst) => {
            if matches!(
                command,
                Command::Request {
                    action: Action::Cancel { .. },
                    ..
                }
            ) {
                let _ = child.commands.send(super::cancel_child(id));
            }
            replay_or_refuse(&child.replies)
        }
        SubagentState::Running(child) => match child.commands.send(command) {
            Ok(()) => ChildCommand::Delivered,
            // The child's queue closed; a request it settled just before exiting is in the index.
            // Re-read before refusing.
            Err(_) => replay_or_refuse(&child.replies),
        },
        SubagentState::Ending(_) | SubagentState::Idle(_) => ChildCommand::NotWaiting,
    }
}
