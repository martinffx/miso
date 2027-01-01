//! Where the store's connection to the Daemon stands, and how it comes back.
//!
//! A dropped connection connects again once, and when that fails the Agent is gone for good
//! (`Lost`). A stop the user asked for (`Stopped`, from the Daemon's `daemon/stopped` notice)
//! leaves the store disconnected: nothing goes out and no EOF reconnects it, until the user next
//! sends something, which wakes a Daemon ([`Remote::wake_for_submission`]). A wake that fails
//! stays `Stopped`, and so does a wake whose triggering write fails, so the user can send again.

use super::{OpenParams, OpenStart, Recovery, Remote, TurnSummary};
use miso_client::{ClientCall, ShutdownParams, Snapshot};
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    /// The connection dropped and connecting again failed, or the Daemon refused a reopen: the
    /// Agent is gone for good, and nothing wakes it.
    Lost,
}

impl ConnectionState {
    /// The Daemon is stopped and waits for the user to send something.
    pub fn is_stopped(self) -> bool {
        matches!(self, Self::Stopped)
    }

    /// The Agent is gone for good: nothing more is sent or answered.
    pub fn is_lost(self) -> bool {
        matches!(self, Self::Lost)
    }

    /// Whether a call may go out now: not once the Agent is lost, and not while the Daemon is
    /// stopped, until a submission wakes it.
    pub fn reaches_daemon(self) -> bool {
        matches!(self, Self::Connected | Self::Restarting)
    }
}

impl Remote {
    pub(crate) fn is_stopped(&self) -> bool {
        self.connection == ConnectionState::Stopped
    }

    /// Why the last thing that needed a Daemon did not happen, since one was last reached: a wake
    /// that failed, a write that failed after one, or a request refused while stopped.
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
        self.session().live().child(session).is_some()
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
        let open = self.open_params();
        match self.daemon.reconnect(&open) {
            Ok((snapshot, version)) => {
                self.connected();
                self.fold_reconnected(snapshot, failed);
                if restarted {
                    let message = version.map_or_else(
                        || "Restarted".to_string(),
                        |version| format!("Restarted on miso {version}"),
                    );
                    self.queue_notice(TurnSummary::Notice(message));
                }
            }
            Err(error) => {
                self.lose(&format!("lost the daemon: {error}"));
            }
        }
    }

    /// The Daemon said it is stopping because the user asked it to (`miso stop`). The store keeps
    /// its Session and its drafts, abandons what was in flight — every unanswered request settled
    /// as rejected, a pending `/reload` failed, a probe or a search in flight given its empty
    /// result — and stays disconnected until the user next sends something. Nothing is replayed.
    pub(super) fn stop(&mut self) {
        self.connection = ConnectionState::Stopped;
        self.refusal = None;
        self.woken = false;
        self.recovery = Recovery::Following;
        // The Daemon is going: what the dead connection still holds — an EOF in this batch or a
        // later one included — is its own traffic, so read and drop it.
        let _ = self.daemon.drain();
        let failed = self.settle_in_flight();
        for id in failed {
            self.yolo_refused(id);
        }
    }

    /// Wakes a stopped Daemon for a submission, before the request that needs it goes out. The
    /// New-versus-Resume choice is the one a reconnect makes, the Snapshot replaces the copy and
    /// is published at once, and the store is connected again. Does nothing when the Daemon can
    /// be reached already; a wake that fails leaves the store `Stopped`, free to be tried again,
    /// and returns why.
    pub(crate) fn wake_for_submission(&mut self) -> Result<(), String> {
        if self.connection != ConnectionState::Stopped {
            return Ok(());
        }
        let failed = self.settle_in_flight();
        let open = self.open_params();
        match self.daemon.wake(&open) {
            Ok((snapshot, _version)) => {
                self.connected();
                self.woken = true;
                self.fold_reconnected(snapshot, failed);
                // Published at once: the submission is resolved and written before the frame
                // drains again, so it must see the root the wake opened. The pinned root stays as
                // the frame pinned it, so no selector reads another Session mid-frame.
                self.published = self.visible();
                Ok(())
            }
            Err(error) => {
                let reason = format!("could not start the daemon: {error}");
                self.note_refusal(&reason);
                Err(reason)
            }
        }
    }

    /// A Daemon was reached: what failed before it is past, and no wake is outstanding.
    fn connected(&mut self) {
        self.connection = ConnectionState::Connected;
        self.refusal = None;
        self.woken = false;
    }

    /// The write a wake made possible did not land: the Daemon went away before taking it. The
    /// store is `Stopped` again, so the user can send once more, and the refusal says so.
    pub(super) fn wake_write_failed(&mut self) {
        self.connection = ConnectionState::Stopped;
        self.woken = false;
        self.note_refusal(DAEMON_STOPPED_TAKING);
    }

    /// The open the next connect makes: `New` when a root without turns has no Session Log to
    /// resume, else `Resume` of the root followed.
    pub(super) fn open_params(&self) -> OpenParams {
        let start = if self.session().id() == self.root
            && self.session().is_root_without_turns()
            && self.session().pending_restorations().is_empty()
        {
            OpenStart::New
        } else {
            OpenStart::Resume { id: self.root }
        };
        OpenParams {
            start,
            ..self.open.clone()
        }
    }

    /// Folds a Snapshot that came of connecting again or of a wake: the copy is replaced, the
    /// requests that were in flight are answered `failed`, and the yolo request is dropped when
    /// the new copy carries yolo.
    pub(super) fn fold_reconnected(&mut self, snapshot: Snapshot, failed: Vec<RequestId>) {
        self.fold_snapshot(snapshot);
        // After the fold, which replaces the copy the error would be shown on. A Session the
        // Daemon reports with yolo on took the request before the drop.
        if self.session().yolo() {
            self.yolo_asked = None;
        }
        for id in failed {
            self.yolo_refused(id);
        }
    }

    /// The cleanup a reconnect, a stop and a wake all make: a probe or a search in flight gets no
    /// answer, a `/reload` fails, and every request unanswered is answered as refused — a dropped
    /// sender would leave its submission awaiting for good. Returns the ids answered, for
    /// `fold_reconnected` to report on the new copy.
    pub(super) fn settle_in_flight(&mut self) -> Vec<RequestId> {
        self.abandon_git();
        self.abandon_files();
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
        failed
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
        let sent = self.send_call(Uuid::new_v4(), call);
        if sent {
            self.connection = ConnectionState::Restarting;
        } else {
            tracing::warn!("could not ask the daemon to shut down");
        }
        sent
    }
}
