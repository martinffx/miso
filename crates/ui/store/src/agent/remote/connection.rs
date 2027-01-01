//! Where the store's connection to the Daemon stands, and how it comes back.
//!
//! A dropped connection connects again once, and when that fails the Agent is gone for good
//! (`Lost`), unless the Daemon refuses this build as too old (`Refused`): then the Runtime
//! relaunches or gives up. A stop the user asked for (`Stopped`, from the Daemon's `daemon/stopped` notice)
//! leaves the store disconnected: nothing goes out and no EOF reconnects it, until an explicit user
//! submission wakes a Daemon ([`Remote::wake_for_submission`]). `Woken` is that one submission,
//! whose request has not been written yet: its write settles the wake, so nothing of a wake
//! outlives the submission that made it. A wake that fails stays `Stopped`, free to be tried again.
//! A wake follows the Session it opened as a reconnect does (`reconnect.rs`), asking for the Mode
//! and Model that were shown before the submission goes out. If the Session goes on in another one
//! all the same, as after another terminal changed it, the submission does not go out.

use super::{
    LastPrompt, OpenParams, OpenStart, Reached, Reconnected, Recovery, Remote, TurnSummary,
    Unwritten,
};
use miso_client::{ClientCall, ShutdownParams};
use miso_core::protocol::{Reply, RequestId};
use miso_core::types::event::Rejection;
use std::sync::Arc;
use uuid::Uuid;

/// The line the Activity Row shows while the Daemon is stopped and the user has sent nothing
/// since.
pub const DAEMON_STOPPED: &str = "daemon stopped";

/// Why an action that needed the Daemon did not reach one: the user stopped it, and only a
/// submission wakes it.
pub const DAEMON_STOPPED_REFUSAL: &str = "the daemon is stopped: send a message to start it";

/// Why a submission that woke the Daemon did not reach it: it went away before taking the
/// message.
pub const DAEMON_STOPPED_TAKING: &str = "the daemon stopped before taking the message";

/// Why a draft written for a Subagent was not sent: the root no longer lists that Subagent, and a
/// draft is never quietly redirected to main.
pub const SUBAGENT_GONE: &str = "that subagent is gone: its message was not sent";

/// Where the connection to the Daemon stands. It starts connected, and only a connection that
/// came of a reconnect or a wake returns it there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ConnectionState {
    #[default]
    Connected,
    /// `/restart` asked the Daemon to stop: the connection is still open, and the next successful
    /// reconnect reports the build it came back on.
    Restarting,
    /// The Daemon said it is stopping because the user asked it to (`miso stop`). The store keeps
    /// its Session and drafts, refuses everything but a submission, and never reconnects on an
    /// EOF.
    Stopped,
    /// A user submission woke a Daemon, and the request that needed it has not been written yet:
    /// that write settles the wake. Nothing of it outlives the submission.
    Woken,
    /// A reconnect met a Daemon that refuses this build as too old, for this reason, until the
    /// Runtime relaunches or gives up: nothing is sent.
    Refused(String),
    /// The connection dropped and connecting again failed, or the Daemon refused a reopen: the
    /// Agent is gone for good, and nothing wakes it.
    Lost,
}

impl ConnectionState {
    /// The Daemon is stopped and waits for the user to send something: only a submission wakes
    /// it, and everything else is refused.
    pub fn is_stopped(&self) -> bool {
        matches!(self, Self::Stopped)
    }

    /// The Agent is gone for good: nothing more is sent or answered.
    pub fn is_lost(&self) -> bool {
        matches!(self, Self::Lost)
    }

    /// Whether a call may go out now: not once the Agent is lost or refused, and not while the
    /// Daemon is stopped, until a submission wakes it.
    pub fn reaches_daemon(&self) -> bool {
        matches!(self, Self::Connected | Self::Restarting | Self::Woken)
    }
}

impl Remote {
    pub(crate) fn is_stopped(&self) -> bool {
        self.connection == ConnectionState::Stopped
    }

    /// Why the last thing that needed a Daemon did not happen, since one was last reached. The
    /// Activity Row shows it; what any action does is decided by the connection, never by this.
    pub(crate) fn refusal(&self) -> Option<Arc<str>> {
        self.refusal.clone()
    }

    /// The root the store follows, which a wake may replace: where main's requests go.
    pub(crate) fn root_id(&self) -> Uuid {
        self.root
    }

    /// Whether the root still lists `session` as a Subagent, so a draft written in its view has
    /// somewhere to go.
    pub(crate) fn lists_child(&self, session: Uuid) -> bool {
        self.lists(session)
    }

    /// Records why the last thing that needed a Daemon did not happen, for the Activity Row.
    pub(crate) fn note_refusal(&mut self, reason: &str) {
        self.refusal = Some(reason.into());
    }

    /// An action that needed a Daemon the user stopped is refused: nothing goes out, the Daemon
    /// is not woken, and the short reason shows where its errors show.
    pub(crate) fn refuse_while_stopped(&mut self) {
        self.note_refusal(DAEMON_STOPPED_REFUSAL);
    }

    /// The connection dropped: connects again, once. Every call unanswered is failed, never sent
    /// again, and the Snapshot replaces the copy. When that fails the store is lost.
    pub(super) fn reconnect(&mut self) {
        let failed = self.settle_in_flight();
        let restarted = self.connection == ConnectionState::Restarting;
        let shown = self.shown_settings();
        match self.daemon.reconnect(&self.open_params()) {
            Reconnected::Attached {
                attached,
                daemon,
                modes,
            } => {
                let message = restarted.then(|| format!("Restarted on miso {daemon}"));
                self.follow_reopened(*attached, daemon, &modes, shown, failed);
                if let Some(message) = message {
                    self.queue_notice(TurnSummary::Notice(message));
                }
            }
            Reconnected::TooOld(why) => {
                self.connection = ConnectionState::Refused(why);
                self.reached = Some(Reached::Refused);
            }
            // The user stopped the Daemon that was connected to, whose notice came too early for
            // `drain`.
            Reconnected::Stopped => {
                self.stop();
                for id in failed {
                    self.yolo_refused(id);
                }
            }
            Reconnected::Failed(error) => self.lose(&format!("lost the daemon: {error}")),
        }
    }

    /// The Daemon said it is stopping because the user asked it to (`miso stop`). The store keeps
    /// its Session and drafts, abandons what was in flight — every unanswered request settled as
    /// rejected, a pending `/reload` failed, a probe or a search in flight given its empty result
    /// — and stays disconnected until a user submission wakes a Daemon. Nothing is replayed.
    pub(super) fn stop(&mut self) {
        self.connection = ConnectionState::Stopped;
        self.refusal = None;
        self.recovery = Recovery::Following;
        self.attaching = None;
        self.self_update.forget();
        // The Daemon is going: what the dead connection still holds — an EOF in this batch or a
        // later one included — is its own traffic, so read and drop it.
        let _ = self.daemon.drain();
        let failed = self.settle_in_flight();
        for id in failed {
            self.yolo_refused(id);
        }
        self.abandon_subagents(DAEMON_STOPPED_REFUSAL);
    }

    /// Wakes a stopped Daemon for a user submission, before the request that needs it goes out.
    /// The New-versus-Resume choice is the one a reconnect makes, the Snapshot replaces the copy
    /// and is published at once, and the store is `Woken` until that request's write settles it.
    /// Does nothing when a Daemon can be reached already. A wake that fails leaves the store
    /// `Stopped`, free to be tried again, and returns why. One that finds the Session in another
    /// Mode or on another Model than was shown says so too, and leaves the store connected: the
    /// user sends again once they see it.
    pub(crate) fn wake_for_submission(&mut self) -> Result<(), String> {
        if self.connection != ConnectionState::Stopped {
            return Ok(());
        }
        let failed = self.settle_in_flight();
        let shown = self.shown_settings();
        let reason = match self.daemon.wake(&self.open_params()) {
            Reconnected::Attached {
                attached,
                daemon,
                modes,
            } => {
                let model = self.window.excerpt().stored_model().cloned();
                let next = self.follow_reopened(*attached, daemon, &modes, shown.clone(), failed);
                // Published at once: the submission is resolved and written before the frame
                // drains again, so it must see the root the wake opened. The pinned root stays as
                // the frame pinned it, so no selector reads another Session mid-frame.
                self.published = self.visible();
                match self.changed_since(&next, &shown, model.as_ref(), &modes) {
                    Some(changed) => changed,
                    None => {
                        // Only now, for what is restored is not the submission, whose own write
                        // settles this. A write that lands makes the store `Connected`, one the
                        // connection refuses leaves the Daemon reached, and one that drops returns
                        // it to `Stopped`, so the message can be sent once more.
                        self.connection = ConnectionState::Woken;
                        return Ok(());
                    }
                }
            }
            // The Runtime relaunches onto a newer build if there is one. If not, the store is
            // `Stopped` as after any wake that failed.
            Reconnected::TooOld(why) => {
                self.reached = Some(Reached::Refused);
                why
            }
            Reconnected::Stopped => DAEMON_STOPPED_TAKING.to_owned(),
            Reconnected::Failed(error) => format!("could not start the daemon: {error}"),
        };
        self.note_refusal(&reason);
        Err(reason)
    }

    /// The submission a wake opened the Daemon for will not be written after all: its draft has
    /// nowhere to go, say. The Daemon stays reached, so nothing of the wake is left behind.
    pub(crate) fn settle_wake(&mut self) {
        if self.connection == ConnectionState::Woken {
            self.connection = ConnectionState::Connected;
        }
    }

    /// The open the next connect makes: `New` when a root without turns has no Session Log to
    /// resume, else `Resume` of the root followed.
    pub(super) fn open_params(&self) -> OpenParams {
        let start = self
            .reopen_id()
            .map_or(OpenStart::New, |id| OpenStart::Resume { id });
        OpenParams {
            start,
            ..self.open.clone()
        }
    }

    /// The cleanup a reconnect, a stop and a wake all make: a probe or a search in flight gets no
    /// answer, a `/reload` fails, and every request unanswered is answered as refused — a dropped
    /// sender would leave its submission awaiting for good. A prompt among them is in doubt.
    /// Returns the ids answered, for `follow_reopened` to report on the new copy.
    pub(super) fn settle_in_flight(&mut self) -> Vec<RequestId> {
        self.abandon_git();
        self.abandon_files();
        self.abandon_find();
        self.abandon_edges("the daemon connection was lost");
        self.abandon_reads("the daemon connection was lost");
        // No answer is coming for the turns asked for either.
        self.pulls.clear();
        if self.reloading.take().is_some() {
            self.queue_notice(TurnSummary::Error(
                "the daemon restarted during /reload; run /reload again".into(),
            ));
        }
        let mut failed = Vec::new();
        for (id, sender) in self.replies.drain() {
            failed.push(id);
            sender.send(Reply::Rejected {
                reason: Rejection::UnknownSession,
            });
        }
        if let LastPrompt::Asked(asked) = self.last_prompt {
            self.last_prompt = if failed.contains(&asked) {
                LastPrompt::InDoubt
            } else {
                LastPrompt::Settled
            };
        }
        failed
    }

    /// Writes one call to the Daemon. A connection that cannot reach the Daemon takes nothing. A
    /// write on the connection a submission's wake opened settles that wake: one the Daemon took
    /// leaves the store `Connected`, one the connection refused leaves it reached, and one that
    /// dropped returns it to `Stopped`, so the message can be sent once more and no reconnect
    /// starts a Daemon the user did not ask for.
    pub(super) fn write(&mut self, id: RequestId, call: ClientCall) -> Result<(), Unwritten> {
        if !self.connection.reaches_daemon() {
            return Err(Unwritten::Unreachable);
        }
        match self.daemon.send(&miso_client::ClientMessage { id, call }) {
            Ok(()) => {
                self.settle_wake();
                Ok(())
            }
            Err(Unwritten::Refused(reason)) => {
                // Nothing was written, so no reply can come; the Daemon is still there.
                self.settle_wake();
                Err(Unwritten::Refused(reason))
            }
            Err(Unwritten::Dropped) if self.connection == ConnectionState::Woken => {
                self.connection = ConnectionState::Stopped;
                let reason = DAEMON_STOPPED_TAKING.to_owned();
                self.note_refusal(&reason);
                Err(Unwritten::Refused(reason))
            }
            Err(error) => Err(error),
        }
    }

    /// Writes a call the store makes by itself, such as `turns`. It is not what the user
    /// sends, so it settles no wake: the submission's own write does.
    pub(super) fn write_unasked(&mut self, id: RequestId, call: ClientCall) -> bool {
        self.connection.reaches_daemon()
            && self
                .daemon
                .send(&miso_client::ClientMessage { id, call })
                .is_ok()
    }

    /// Asks the Daemon to shut down and remembers that a restart is on its way, so the reconnect
    /// reports the build it came back on. Nothing is asked of a Daemon that is stopped or gone.
    pub(crate) fn shutdown(&mut self) -> bool {
        if !self.connection.reaches_daemon() {
            if self.connection == ConnectionState::Stopped {
                self.note_refusal(DAEMON_STOPPED_REFUSAL);
            }
            return false;
        }
        let call = ClientCall::Shutdown(ShutdownParams::default());
        let sent = self.write(Uuid::new_v4(), call).is_ok();
        if sent {
            self.connection = ConnectionState::Restarting;
        } else {
            tracing::warn!("could not ask the daemon to shut down");
        }
        sent
    }
}
