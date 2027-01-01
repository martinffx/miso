//! What connecting to the Daemon again brings back, by a reconnect or a wake (`connection.rs`). The
//! store takes the `attach` answer and its last turns; the requests that were waiting are failed, not sent again. A Daemon
//! that refuses this build as too old is reported to the Runtime, which relaunches or gives up.
//!
//! A reloaded root opens in the configured Mode, so the store then asks for the Mode it was
//! showing, and for the Model of a Session with no turns.

use super::{ConnectionState, LastPrompt, Remote};
use miso_client::{
    Attached, ClientCall, ListedState, OPENING_TURNS, RequestParams, ShownSettings, TurnRange,
    Window, goes_on_in,
};
use miso_core::config::ModelId;
use miso_core::protocol::RequestId;
use miso_core::types::Excerpt;
use std::io;
use std::time::Instant;
use uuid::Uuid;

/// How a connection was made again.
#[derive(Debug)]
pub enum Reconnected {
    /// Attached to a Daemon built as `daemon`, commit included.
    Attached {
        attached: Box<Attached>,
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
        let held = self.window.excerpt();
        let no_log = held.id() == self.root && held.has_no_log();
        (!no_log).then_some(self.root)
    }

    /// Follows the Session a reconnect or a wake opened, on a Daemon built as `daemon`: the
    /// `attach` answer replaces the root, and what was `shown` is asked for where the reload lost
    /// it, unless it is a Mode that is not among `modes` any more. The requests `failed` were in
    /// flight. Returns the root the Daemon opened.
    ///
    /// The turn a held view of main is at is loaded before the root is replaced, when the last
    /// turns of the same root do not have it.
    pub(super) fn follow_reopened(
        &mut self,
        attached: Attached,
        daemon: semver::Version,
        modes: &[String],
        mut shown: ShownSettings,
        failed: Vec<RequestId>,
    ) -> Excerpt {
        self.connection = ConnectionState::Connected;
        // What failed before a Daemon was reached is past.
        self.refusal = None;
        self.unanswered.extend(failed);
        let Attached { snapshot, turns } = attached;
        let window = Window::new(turns, Instant::now());
        let next = window.excerpt();
        let open_subagent = snapshot
            .subagents
            .iter()
            .any(|listed| matches!(listed.state, ListedState::Running { .. }));
        let anchor = self.anchor.filter(|turn| {
            self.viewed.is_none()
                && next.id() == self.root
                && window.turns().iter().all(|held| held.id() != *turn)
        });
        match anchor {
            Some(turn) => {
                let n = OPENING_TURNS;
                let range = TurnRange::Around { n, turn };
                self.assemble_from(snapshot, range, Some(Box::new(window)));
            }
            None => self.install_root(snapshot, window),
        }
        shown.mode.take_if(|mode| !modes.contains(&mode.id));
        self.ask_shown(&next, open_subagent, shown);
        self.reached = Some(Reached::Daemon(daemon));
        next
    }

    /// After the new root is in place, which replaces the copy the error would be shown on. A
    /// Session the Daemon reports with yolo on took the request before the drop.
    pub(super) fn report_unanswered(&mut self) {
        let failed = std::mem::take(&mut self.unanswered);
        if !failed.is_empty() && self.window.yolo() {
            self.yolo_asked = None;
        }
        for id in failed {
            self.yolo_refused(id);
        }
    }

    pub(in crate::agent) fn restore_settings(&mut self, shown: ShownSettings) {
        let (root, open) = (self.window.excerpt(), self.has_open_subagent());
        self.ask_shown(&root, open, shown);
    }

    /// Asks for what `shown` has that `root` does not show.
    fn ask_shown(&mut self, root: &Excerpt, open_subagent: bool, mut shown: ShownSettings) {
        let (mode, model) = (shown.ask_mode(root, open_subagent), shown.ask_model(root));
        for action in mode.into_iter().chain(model) {
            let session_id = self.root;
            let call = ClientCall::Request(RequestParams { session_id, action });
            // Nobody waits for the reply: a write that fails is followed by a drop, which asks
            // again.
            let _ = self.write(Uuid::new_v4(), call);
        }
        self.shown = shown;
    }

    /// Why a message written while `shown` and `model` were showing would not run in them on
    /// `root`, though both are asked for where the reload lost them: another Client changed one on
    /// purpose, the work that was cut off goes on in its own Mode, or the Daemon no longer has the
    /// Mode.
    pub(super) fn changed_since(
        &self,
        root: &Excerpt,
        shown: &ShownSettings,
        model: Option<&ModelId>,
        modes: &[String],
    ) -> Option<String> {
        let mode = shown.mode.as_ref().map(|mode| mode.id.as_str());
        let mode = mode.filter(|mode| {
            let exists = modes.iter().any(|id| id == mode);
            !exists
                || (self.shown.mode.is_none() && !goes_on_in(root, mode, self.has_open_subagent()))
        });
        let model = model.filter(|model| {
            self.shown.model.is_none() && root.stored_model().is_some_and(|given| given != *model)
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
        self.shown.clone().or_of(&self.window.excerpt())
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
