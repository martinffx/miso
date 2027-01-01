//! What connecting to the Daemon again brings back, by a reconnect or a wake (`connection.rs`). The
//! store takes the Snapshot; the requests that were waiting are failed, not sent again. A Daemon
//! that refuses this build as too old is reported to the Runtime, which relaunches or gives up.
//!
//! A reloaded root opens in the configured Mode, so the store then asks for the Mode it was
//! showing, and for the Model of a Session with no turns.

use super::{ConnectionState, LastPrompt, Remote};
use miso_client::{ClientCall, ListedState, RequestParams, ShownSettings, Snapshot, goes_on_in};
use miso_core::config::ModelId;
use miso_core::protocol::RequestId;
use miso_core::session_log::stored_model;
use std::io;
use uuid::Uuid;

/// How a connection was made again.
#[derive(Debug)]
pub enum Reconnected {
    /// Attached to a Daemon built as `daemon`, commit included.
    Attached {
        snapshot: Box<Snapshot>,
        daemon: semver::Version,
        /// The ids of the Modes it has.
        modes: Vec<String>,
    },
    /// The Daemon refuses this build as too old, and why.
    TooOld(String),
    /// The Daemon said the user stopped it (`miso stop`).
    Stopped,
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
    /// Snapshot replaces the copy, and what was `shown` is asked for where the reload lost it,
    /// unless it is a Mode that is not among `modes` any more. The requests `failed` were in flight.
    pub(super) fn follow_reopened(
        &mut self,
        snapshot: Snapshot,
        daemon: semver::Version,
        modes: &[String],
        mut shown: ShownSettings,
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
        shown.mode.take_if(|mode| !modes.contains(&mode.id));
        self.restore_settings(shown);
        self.reached = Some(Reached::Daemon(daemon));
    }

    pub(in crate::agent) fn restore_settings(&mut self, mut shown: ShownSettings) {
        let open = self.has_open_subagent();
        let root = self.replica.session();
        let (mode, model) = (shown.ask_mode(root, open), shown.ask_model(root));
        for action in mode.into_iter().chain(model) {
            let session_id = self.root;
            let call = ClientCall::Request(RequestParams { session_id, action });
            // Nobody waits for the reply: a write that fails is followed by a drop, which asks
            // again.
            let _ = self.write(Uuid::new_v4(), call);
        }
        self.shown = shown;
    }

    /// Why a message written while `shown` and `model` were showing would not run in them, though
    /// both are asked for where the reload lost them: another Client changed one on purpose, the
    /// work that was cut off goes on in its own Mode, or the Daemon no longer has the Mode.
    pub(super) fn changed_since(
        &self,
        shown: &ShownSettings,
        model: Option<&ModelId>,
        modes: &[String],
    ) -> Option<String> {
        let root = self.session();
        let mode = shown.mode.as_ref().map(|mode| mode.id.as_str());
        let mode = mode.filter(|mode| {
            let exists = modes.iter().any(|id| id == mode);
            !exists
                || (self.shown.mode.is_none() && !goes_on_in(root, mode, self.has_open_subagent()))
        });
        let model = model.filter(|model| {
            self.shown.model.is_none() && stored_model(root).is_some_and(|given| given != *model)
        });
        let (what, was) = match (mode, model) {
            (Some(mode), _) => ("Mode", mode.to_owned()),
            (None, Some(model)) => ("Model", model.to_string()),
            (None, None) => return None,
        };
        Some(format!(
            "the {what} is no longer '{was}': the message was not sent"
        ))
    }

    /// Whether the Daemon listed a Subagent whose Assignment is open.
    fn has_open_subagent(&self) -> bool {
        self.subagents
            .iter()
            .any(|entry| matches!(entry.listed.state, ListedState::Running { .. }))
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
