//! Ctrl-C: the Cancel it sends, and when that has settled.

use std::io::Write;

use miso_core::protocol::{Action, Reply, RequestId};
use miso_core::session_log::Seq;
use miso_core::types::UserTurnStatus;

use super::{Run, STOPPED};
use crate::ownership::Standing;

/// The Cancel that a Ctrl-C sent.
pub(super) struct Cancel {
    id: RequestId,
    /// The prompt was not taken up when it was sent, so it may leave the prompt queued.
    prompt_queued: bool,
    answer: CancelAnswer,
}

#[derive(Clone, Copy)]
enum CancelAnswer {
    Awaited,
    /// Accepted, with the last line it committed.
    Accepted(Seq),
    Refused,
}

impl Cancel {
    pub(super) fn id(&self) -> RequestId {
        self.id
    }

    /// The Daemon's reply to request `id`, which may be another one's.
    pub(super) fn replied(&mut self, id: RequestId, reply: &Reply) {
        if id == self.id {
            self.answer = match reply {
                Reply::Accepted { seqs, .. } => CancelAnswer::Accepted(*seqs.end()),
                // It took effect, and its lines were not written.
                Reply::Failed { .. } => CancelAnswer::Accepted(0),
                Reply::Rejected { .. } => CancelAnswer::Refused,
            };
        }
    }
}

impl<E: Write> Run<E> {
    /// The first Ctrl-C cancels the root's work, unless it is someone else's; the second ends the
    /// run.
    pub(super) fn interrupt(&mut self) -> Result<(), String> {
        if std::mem::replace(&mut self.interrupted, true) {
            return Err(STOPPED.into());
        }
        if self.is_taken_over() {
            return Ok(());
        }
        self.cancel()
    }

    pub(super) fn cancel(&mut self) -> Result<(), String> {
        let prompt_queued = !self.follow.running_ours();
        let id = RequestId::new_v4();
        let turn_id = self.follow.cancelling(id);
        self.send_cancel(id, prompt_queued, Action::Cancel { turn_id })
    }

    /// Sends a Cancel the lost connection never answered again, under its own id, so that it acts
    /// once (`PromptCalls::resend_cancels`). None is due when the Session shows the stop.
    pub(super) fn resend_cancel(&mut self) -> Result<(), String> {
        let resent = self.follow.resend_cancels().pop();
        let Some(cancel) = &mut self.cancel else {
            return Ok(());
        };
        let Some((id, turn_id)) = resent else {
            cancel.answer = CancelAnswer::Accepted(0);
            return Ok(());
        };
        let prompt_queued = cancel.prompt_queued;
        self.send_cancel(id, prompt_queued, Action::Cancel { turn_id })
    }

    fn send_cancel(
        &mut self,
        id: RequestId,
        prompt_queued: bool,
        action: Action,
    ) -> Result<(), String> {
        self.cancel = Some(Cancel {
            id,
            prompt_queued,
            answer: CancelAnswer::Awaited,
        });
        let sent = self.send(id, action);
        self.unless_reachable(sent)
            .map_err(|error| format!("could not send the cancel: {error}"))
    }

    /// Whether a Cancel still waits for its answer, or for the lines it committed.
    pub(super) fn cancelling(&self) -> bool {
        match self.cancel.as_ref().map(|cancel| cancel.answer) {
            Some(CancelAnswer::Awaited) => true,
            Some(CancelAnswer::Accepted(last)) => self.follow.replicas().seq() < last,
            Some(CancelAnswer::Refused) | None => false,
        }
    }

    /// Goes on from a Cancel that has settled while the prompt is still there: one refused because
    /// this run's work moved on is sent again, and one that left the prompt queued ends the run.
    pub(super) fn follow_cancel(&mut self) -> Result<(), String> {
        let Some(cancel) = &self.cancel else {
            return Ok(());
        };
        if self.cancelling() {
            return Ok(());
        }
        let prompt_queued = cancel.prompt_queued;
        if matches!(cancel.answer, CancelAnswer::Refused) && !self.is_taken_over() {
            if prompt_queued && self.follow.running_ours() {
                return self.cancel();
            }
            let id = RequestId::new_v4();
            if let Some(turn_id) = self.follow.retry(id) {
                return self.send_cancel(id, false, Action::Cancel { turn_id });
            }
        }
        if prompt_queued {
            return Err(STOPPED.into());
        }
        Ok(())
    }

    /// Whether an interrupted run leaves its prompt in the Session, as far as it knows.
    pub(super) fn may_still_run(&mut self) -> bool {
        let queued = self.follow.ours().iter().next().is_some_and(|key| {
            let turn = self.root().user_turn(key.turn);
            turn.is_some_and(|turn| {
                !matches!(
                    turn.status(),
                    UserTurnStatus::Submitting | UserTurnStatus::Done
                )
            })
        });
        let ran = Standing::TakenOver {
            prompt_taken_up: true,
        };
        queued || (self.follow.prompts().is_open() && self.ownership.standing() != ran)
    }
}
