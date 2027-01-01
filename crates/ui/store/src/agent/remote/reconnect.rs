//! A dropped connection. The store connects again once and takes the Snapshot it answers; the
//! requests that were waiting are failed, not sent again, and when it cannot connect the store is
//! lost. A Daemon that refuses this build as too old leaves the store unable to send until the
//! Runtime relaunches or gives up.
//!
//! A reloaded root opens in the configured Mode, so the store then asks for the Mode it was
//! showing, and for the Model of a Session with no turns.

use super::{Link, Remote};
use crate::turn::TurnSummary;
use miso_client::{ClientCall, OpenParams, OpenStart, RequestParams, Snapshot};
use miso_client::{reload_lost_mode, reload_lost_model};
use miso_core::config::{ModelId, Setting};
use miso_core::protocol::{Action, Reply};
use miso_core::session_log::stored_model;
use miso_core::types::Session;
use miso_core::types::event::Rejection;
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ShownMode {
    id: String,
    /// The Mode the Session had logged, which another one since was set on purpose.
    #[serde(default)]
    logged: Option<String>,
}

/// The Mode a Client showed, and the Model of a Session with no turns, while they are still to be
/// restored. A relaunch hands them to the Miso that takes over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShownSettings {
    mode: Option<ShownMode>,
    model: Option<ModelId>,
}

impl ShownSettings {
    /// What is still to be restored, and for the rest what `root` shows. One that already waits
    /// stands, so that a second drop does not take what a reload gave for what was shown.
    fn or_of(mut self, root: &Session) -> Self {
        let mode = root.live().mode();
        if self.mode.is_none() && !mode.is_empty() {
            self.mode = Some(ShownMode {
                id: mode.to_owned(),
                logged: root.logged_mode().map(str::to_owned),
            });
        }
        // A root with no configuration yet has not opened, so its Model was never shown.
        let opened = root.live().config().is_some();
        if self.model.is_none() && opened && root.is_root_without_turns() {
            self.model = stored_model(root).cloned();
        }
        self
    }

    /// For a Session opened in place of the one these were shown on, which has logged no Mode.
    pub fn for_new_session(mut self) -> Self {
        if let Some(mode) = &mut self.mode {
            mode.logged = None;
        }
        self
    }

    /// Forgets what `root` shows again.
    pub(super) fn shown_by(&mut self, root: &Session) {
        self.mode.take_if(|mode| mode.id == root.live().mode());
        self.model
            .take_if(|model| stored_model(root) == Some(model));
    }

    /// The user asks for `action`, which replaces what was to be restored.
    pub(super) fn overridden_by(&mut self, action: &Action) {
        match action {
            Action::SetMode(_) | Action::SetSetting(Setting::Mode(_)) => self.mode = None,
            Action::SetModel(_) | Action::SetSetting(Setting::Model(_)) => self.model = None,
            _ => {}
        }
    }
}

impl Remote {
    /// The root to open again, none for one with no turns and no restorations, which has no log.
    pub(in crate::agent) fn reopen_id(&self) -> Option<Uuid> {
        let session = self.session();
        let no_log = session.id() == self.root
            && session.is_root_without_turns()
            && session.pending_restorations().is_empty();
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
        if self
            .asking
            .take()
            .is_some_and(|asked| failed.contains(&asked))
        {
            self.prompt_in_doubt = true;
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
        shown
            .mode
            .take_if(|mode| !reload_lost_mode(root, &mode.id, mode.logged.as_deref()));
        shown.model.take_if(|model| !reload_lost_model(root, model));
        let mode = shown
            .mode
            .as_ref()
            .map(|mode| Action::SetMode(mode.id.clone()));
        let model = shown.model.clone().map(Action::SetModel);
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
        self.prompt_in_doubt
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
