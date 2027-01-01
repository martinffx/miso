//! What connecting to the Daemon again brings back, by a reconnect or a wake (`connection.rs`). The
//! store takes the Snapshot; the requests that were waiting are failed, not sent again. A Daemon
//! that refuses this build as too old is reported to the Runtime, which relaunches or gives up.
//!
//! A reloaded root opens in the configured Mode, so the store then asks for the Mode it was
//! showing, and for the Model of a Session with no turns.

use super::{ConnectionState, LastPrompt, Remote};
use miso_client::{ClientCall, RequestParams, ShownSettings, Snapshot};
use miso_core::protocol::RequestId;
use std::io;
use uuid::Uuid;

/// How a connection was made again.
#[derive(Debug)]
pub enum Reconnected {
    /// Attached to a Daemon built as `daemon`, commit included.
    Attached {
        snapshot: Box<Snapshot>,
        daemon: semver::Version,
    },
    /// The Daemon refuses this build as too old, and why.
    TooOld(String),
    Failed(io::Error),
}

/// What the last reconnect or wake reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reached {
    Daemon(semver::Version),
    /// A Daemon that refuses this build as too old.
    Refused,
}

impl Remote {
    /// The root to open again, none for one with no turns and no restorations, which has no log.
    pub(in crate::agent) fn reopen_id(&self) -> Option<Uuid> {
        let session = self.session();
        let no_log = session.id() == self.root && session.has_no_log();
        (!no_log).then_some(self.root)
    }

    /// Follows the Session a reconnect or a wake opened, on a Daemon built as `daemon`: the
    /// Snapshot replaces the copy, and what was `shown` is asked for where the reload lost it. The
    /// requests `failed` were in flight.
    pub(super) fn follow_reopened(
        &mut self,
        snapshot: Snapshot,
        daemon: semver::Version,
        shown: ShownSettings,
        failed: Vec<RequestId>,
    ) {
        self.connection = ConnectionState::Connected;
        // What failed before a Daemon was reached is past.
        self.refusal = None;
        self.fold_snapshot(snapshot);
        // After the fold, which replaces the copy the error would be shown on. A Session the
        // Daemon reports with yolo on took the request before the drop.
        if self.session().yolo() {
            self.yolo_asked = None;
        }
        for id in failed {
            self.yolo_refused(id);
        }
        self.restore_settings(shown);
        self.reached = Some(Reached::Daemon(daemon));
    }

    pub(in crate::agent) fn restore_settings(&mut self, mut shown: ShownSettings) {
        let root = self.replica.session();
        let (mode, model) = (shown.ask_mode(root), shown.ask_model(root));
        for action in mode.into_iter().chain(model) {
            let session_id = self.root;
            let call = ClientCall::Request(RequestParams { session_id, action });
            // Nobody waits for the reply: a write that fails is followed by a drop, which asks
            // again.
            let _ = self.write(Uuid::new_v4(), call);
        }
        self.shown = shown;
    }

    pub(in crate::agent) fn shown_settings(&self) -> ShownSettings {
        self.shown.clone().or_of(self.session())
    }

    pub(in crate::agent) fn take_reached(&mut self) -> Option<Reached> {
        self.reached.take()
    }

    pub(in crate::agent) fn prompt_in_doubt(&self) -> bool {
        matches!(self.last_prompt, LastPrompt::InDoubt)
    }

    pub(in crate::agent) fn give_up(&mut self) {
        if let ConnectionState::Refused(why) = &self.connection {
            let lost = format!("lost the daemon: {why}");
            self.lose(&lost);
            self.published = self.visible();
        }
    }
}

#[cfg(test)]
mod tests;
