//! A dropped connection. The store connects again once and takes the Snapshot it answers; the
//! requests that were waiting are failed, not sent again, and when it cannot connect the store is
//! lost. A Daemon that refuses this build as too old leaves the store unable to send until the
//! Runtime relaunches or gives up.
//!
//! A reloaded root opens in the configured Mode, so the store then asks for the Mode it was
//! showing, and for the Model of a Session with no turns.

use super::{LastPrompt, Link, Remote};
use crate::turn::TurnSummary;
use miso_client::{ClientCall, OpenParams, OpenStart, RequestParams, ShownSettings, Snapshot};
use miso_core::protocol::Reply;
use miso_core::types::event::Rejection;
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

/// What the last reconnect reached.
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

    /// The connection dropped: connects again, once. Every call unanswered is failed, never sent
    /// again, and the Snapshot replaces the copy. When that fails the store is lost.
    pub(super) fn reconnect(&mut self) {
        self.abandon_git();
        self.abandon_files();
        if self.reloading.take().is_some() {
            self.notice = Some(TurnSummary::Error(
                "the daemon restarted during /reload; run /reload again".into(),
            ));
        }
        // A dropped sender would leave its submission awaiting for good: answer each as refused.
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
        let shown = std::mem::take(&mut self.shown).or_of(self.replica.session());
        let start = self
            .reopen_id()
            .map_or(OpenStart::New, |id| OpenStart::Resume { id });
        let open = OpenParams {
            start,
            ..self.open.clone()
        };
        match self.connection.reconnect(&open) {
            Reconnected::Attached { snapshot, daemon } => {
                self.fold_snapshot(*snapshot);
                // After the fold, which replaces the copy the error would be shown on. A Session
                // the Daemon reports with yolo on took the request before the drop.
                if self.session().yolo() {
                    self.yolo_asked = None;
                }
                for id in failed {
                    self.yolo_refused(id);
                }
                if std::mem::take(&mut self.restarting) {
                    self.notice = Some(TurnSummary::Notice(format!("Restarted on miso {daemon}")));
                }
                self.restore_settings(shown);
                self.reached = Some(Reached::Daemon(daemon));
            }
            Reconnected::TooOld(why) => {
                self.restarting = false;
                self.shown = shown;
                self.link = Link::Refused(why);
                self.reached = Some(Reached::Refused);
            }
            Reconnected::Failed(error) => {
                self.restarting = false;
                self.lose(&format!("lost the daemon: {error}"));
            }
        }
    }

    pub(in crate::agent) fn restore_settings(&mut self, mut shown: ShownSettings) {
        let root = self.replica.session();
        let (mode, model) = (shown.ask_mode(root), shown.ask_model(root));
        for action in mode.into_iter().chain(model) {
            let session_id = self.root;
            let call = ClientCall::Request(RequestParams { session_id, action });
            // Nobody waits for the reply: a write that fails is followed by a drop, which asks
            // again.
            let _ = self.send_call(Uuid::new_v4(), call);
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
        if let Link::Refused(why) = &self.link {
            let lost = format!("lost the daemon: {why}");
            self.lose(&lost);
            self.published = self.visible();
        }
    }
}

#[cfg(test)]
mod tests;
