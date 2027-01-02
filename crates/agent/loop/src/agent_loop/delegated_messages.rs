//! The user's text addressed to a Subagent, from the Client to the Subagent and back.
//!
//! Main's loop reads the text once, records a Delegated Message as sending, and puts the request
//! aside. A task then flushes main's log, hands the message to the coordinator and reports what
//! became of it as a Child Event, which the loop settles: the Delegated Message becomes delivered
//! or not delivered, and only then does the Client get its reply. Nothing waits in main's loop.
//!
//! Every message the loop took is answered before a drain ends. Ctrl-C and exit shut the
//! gate first, so a message still flushing is refused instead of reaching a coordinator that would
//! start a Subagent after the drain; one the coordinator already has is answered by the drain.

use super::root_subagents::names_active_work;
use crate::command::submission::{ResolvedSubmission, check_input, resolve_submission};
use crate::subagents::{ChildEvent, SubagentHandle};
use miso_core::protocol::{Action, Message, Outcome, RequestId, Sender};
use miso_core::types::event::Rejection;
use miso_core::types::{DelegatedMessageStatus, MessageContent, Session};
use miso_session::{ChildSession, LiveSession, SuspendedRequest};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::task::JoinSet;
use uuid::Uuid;

/// Whether a message may still be handed to the coordinator. A hand-over and a shutting of the
/// gate never overlap, so a message is sent before the coordinator is asked to drain, or refused.
#[derive(Clone, Default)]
struct Gate(Arc<Mutex<GateState>>);

#[derive(Default, PartialEq, Eq)]
enum GateState {
    #[default]
    Open,
    Shut,
}

impl Gate {
    fn set(&self, state: GateState) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    /// Runs `hand_over` if the gate is open, and says whether it did.
    fn pass<T>(&self, hand_over: impl FnOnce() -> T) -> Option<T> {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (*state == GateState::Open).then(hand_over)
    }
}

/// What the user typed for a Subagent: text, read once as a submission, or a command to run.
pub(super) enum UserInput<'a> {
    Text(&'a str),
    Command(&'a str),
}

impl<'a> UserInput<'a> {
    pub(super) fn of(action: &'a Action) -> Option<Self> {
        match action {
            Action::SubmitComposer { text, .. } => Some(Self::Text(text)),
            Action::SubmitShell { command, .. } => Some(Self::Command(command)),
            _ => None,
        }
    }
}

/// What answers a request that was put aside, once its message settles.
///
/// A closure, not the `SuspendedRequest` itself: the loop holds `Sending` across awaits, and a
/// field of that type makes the compiler's `Send` check of the Subagents' task overflow its
/// recursion limit.
type Parked = Box<dyn FnOnce(&mut LiveSession, &Result<(), Rejection>) + Send>;

/// The user's messages main has recorded and not yet answered: each request put aside until the
/// message settles, and the tasks that flush and deliver them.
#[derive(Default)]
pub(super) struct Sending {
    parked: HashMap<RequestId, Parked>,
    tasks: JoinSet<()>,
    gate: Gate,
}

impl Sending {
    pub(super) fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }

    /// Stops handing messages to the coordinator: what is still flushing is refused.
    pub(super) fn shut(&self) {
        self.gate.set(GateState::Shut);
    }

    /// Hands messages to the coordinator again, once a drain has answered every one.
    pub(super) fn reopen(&self) {
        self.gate.set(GateState::Open);
    }

    /// Waits until every task is over: each refused at the shut gate, or answered by the drain.
    pub(super) async fn join(&mut self) {
        while self.tasks.join_next().await.is_some() {}
    }

    /// Answers a user's input addressed to Subagent `child_id` of this Session, once: the request
    /// is refused at once, answered from an earlier record of its id, or put aside until its
    /// message settles. The request is open when this is called.
    pub(super) fn deliver_user_input(
        &mut self,
        handle: SubagentHandle,
        skills: &miso_core::skills::SkillCatalog,
        live: &mut LiveSession,
        request_id: RequestId,
        child_id: Uuid,
        input: UserInput<'_>,
    ) {
        let (message, content) = match input {
            // A command is never parsed: no built-in, Skill or `@file`.
            UserInput::Command(command) => {
                if let Err(error) = check_input(command) {
                    return live.record_rejection(error);
                }
                (
                    Message {
                        id: request_id,
                        text: command.to_owned(),
                        from: Sender::UserShellCall,
                    },
                    MessageContent::UserShellCall(command.to_owned()),
                )
            }
            UserInput::Text(text) => match resolve_submission(text, skills) {
                Ok(ResolvedSubmission::UserInput(text)) => (
                    Message {
                        id: request_id,
                        text: text.content.clone(),
                        from: Sender::User {
                            skill: text.skill_request,
                        },
                    },
                    MessageContent::Text(text.content),
                ),
                // A built-in acts on the whole Session, not on a Subagent.
                Ok(ResolvedSubmission::Builtin(_)) => {
                    return live.record_rejection(Rejection::ChildNotWaiting);
                }
                Err(error) => return live.record_rejection(error),
            },
        };
        let child = live.feed_handle().children().session(child_id);
        let Some(recipient) = live
            .session()
            .recipient(child_id, child.as_ref().map(|child| &child.session))
        else {
            return live.record_rejection(Rejection::UnknownSession);
        };
        // A retry after a restart that lost the index: the record, not the Subagent, answers it.
        if let Some(earlier) = live.session().delegated_message(request_id) {
            return match earlier.delivery().clone() {
                DelegatedMessageStatus::Delivered => live.record_outcome(Outcome::UserTurn),
                DelegatedMessageStatus::NotDelivered { reason } => {
                    live.record_rejection(Rejection::DeliveryFailed(reason));
                }
                DelegatedMessageStatus::Sending => live.record_rejection(
                    Rejection::DeliveryFailed("an earlier send is unsettled".into()),
                ),
            };
        }
        if matches!(
            message.from,
            Sender::UserShellCall | Sender::User { skill: Some(_) }
        ) && runs_external(live, child_id, child.as_ref())
        {
            return live.record_rejection(Rejection::DeliveryFailed(
                "ACP Subagents accept plain text only. Shell commands and Miso Skills are unavailable.".into(),
            ));
        }
        // Put aside before anything is committed, so the record is written as it comes.
        let parked = live.suspend_request();
        if !live.change(|draft| {
            draft.apply_certain_decider(|s| s.record_message_to(request_id, recipient, content))
        }) {
            live.resume_request(parked);
            return live.record_rejection(Rejection::UnknownSession);
        }
        while self.tasks.try_join_next().is_some() {}
        let (flush, gate) = (live.flush_handle(), self.gate.clone());
        self.tasks.spawn(async move {
            // The record is on disk before the Subagent can have the message.
            let sent = match flush.flush().await {
                Ok(()) => gate
                    .pass(|| handle.begin_delivery(child_id, message))
                    .ok_or_else(|| {
                        Rejection::DeliveryFailed("main was stopped before it was sent".into())
                    }),
                Err(error) => Err(Rejection::DeliveryFailed(format!(
                    "main's log could not be written: {error}"
                ))),
            };
            match sent {
                Ok(answer) => handle.report_answer(request_id, answer).await,
                Err(reason) => handle.report(request_id, Err(reason)),
            }
        });
        self.parked.insert(request_id, settling(request_id, parked));
    }

    /// Settles the message a Child Event says is settled, if it is one of this Session's.
    pub(super) fn settled(&mut self, event: &ChildEvent, live: &mut LiveSession) {
        if let ChildEvent::MessageSettled {
            delegating_session_id,
            message_id,
            outcome,
            ..
        } = event
            && *delegating_session_id == live.id()
        {
            self.settle(live, *message_id, outcome);
        }
    }

    /// Refuses every message still unanswered: after a drain none can have an answer coming.
    pub(super) fn settle_rest(&mut self, live: &mut LiveSession) {
        let unreachable = Err(Rejection::DeliveryFailed(
            "the Subagent could not be reached".into(),
        ));
        for id in self.parked.keys().copied().collect::<Vec<_>>() {
            self.settle(live, id, &unreachable);
        }
    }

    /// Answers message `id` as `outcome` says, once.
    fn settle(&mut self, live: &mut LiveSession, id: RequestId, outcome: &Result<(), Rejection>) {
        if let Some(settle) = self.parked.remove(&id) {
            settle(live, outcome);
        }
    }
}

/// Settles message `id` and sends its Client the reply, resuming the request `parked`.
fn settling(id: RequestId, parked: SuspendedRequest) -> Parked {
    Box::new(move |live, outcome| {
        // A request is open only if the loop was serving one, which the settle must not join.
        live.finish_request();
        live.resume_request(parked);
        let delivery = match outcome {
            Ok(()) => DelegatedMessageStatus::Delivered,
            Err(reason) => DelegatedMessageStatus::NotDelivered {
                reason: reason.to_string(),
            },
        };
        live.change(|draft| {
            draft.apply_certain_decider(|s| s.settle_delegated_message(id, delivery));
        });
        match outcome {
            Ok(()) => live.record_outcome(Outcome::UserTurn),
            Err(reason) => live.record_rejection(reason.clone()),
        }
        live.finish_request();
    })
}

/// Records the stop the user sent a running Subagent under `id`, delivered: the Subagent answers
/// the Client itself, so this never waits. A retry records nothing twice.
// review-decision: the stop is recorded Delivered when the coordinator queues it to the
// Subagent's loop, while the Subagent's feed is what is checked for active work; the
// Subagent's own, fresher Session can reject the Cancel as TurnMoved, so the note can
// say a stop was delivered that did not take effect. No state is corrupted and the window needs
// replica lag. Reconsider if the Subagent's reply should carry that the stop took effect and be
// the record's source.
pub(super) fn record_stop(live: &mut LiveSession, id: RequestId, child: &Session) {
    live.change(|draft| {
        if draft
            .apply_certain_decider(|s| s.record_delegated_message(id, child, MessageContent::Stop))
        {
            draft.apply_certain_decider(|s| {
                s.settle_delegated_message(id, DelegatedMessageStatus::Delivered)
            });
        }
    });
}

/// Whether an external agent runs Subagent `id`. One whose result main holds has no feed, so
/// its log says.
fn runs_external(live: &LiveSession, id: Uuid, child: Option<&ChildSession>) -> bool {
    match child {
        Some(child) => !child.session.runtime().is_native(),
        None => live
            .store()
            .read_child(live.session().id(), id)
            .is_ok_and(|stored| !stored.session.runtime().is_native()),
    }
}

/// The Subagent a Cancel names the active work of, if its own feed says so.
pub(super) fn stopped_child(live: &LiveSession, id: Uuid, turn_id: Uuid) -> Option<Session> {
    let child = live.feed_handle().children().session(id);
    child
        .map(|child| child.session)
        .filter(|child| names_active_work(child, turn_id))
}
