//! The connection to the Daemon dropped, as when it restarts: the run opens its Session again
//! and follows it from the new Snapshot. The prompt is never sent again.

use std::io::Write;
use std::sync::Arc;

use miso_client::{ConnectError, OpenParams, OpenStart, Patience, RootLoop, Seated, Target};

use super::{LOST, MAY_STILL_RUN, Recovery, Run, STOPPED, Submission};
use crate::inbox::{Inbox, Input};

/// How the run reaches its Daemon again. A Server in this process has none: it does not drop
/// the run and come back.
pub struct Reach {
    pub target: Arc<Target>,
    /// The open that made the Session live; its start is replaced by a resume.
    pub open: OpenParams,
    pub patience: Patience,
}

impl<E: Write> Run<E> {
    pub(super) fn reconnect(&mut self, inbox: &Inbox) -> Result<(), String> {
        let seated = self.reopen(inbox)?;
        let (sending, receiving) = seated.client.split();
        inbox
            .read(receiving)
            .map_err(|error| format!("could not read from the daemon: {error}"))?;
        self.sending = sending;
        // What was asked of the old connection is not answered: ask again where it is still due.
        self.recovery = Recovery::Following;
        self.decided.clear();
        // The Daemon may have only dropped the connection, which cannot be told here, so
        // `LoadedAgain` ends nothing while a reply is open or being sent.
        if self
            .follow
            .resnapshot_of(*seated.snapshot, RootLoop::LoadedAgain)
        {
            self.ownership.ambiguous_prompt();
        }
        self.load_running()?;
        let shown = self
            .follow
            .ours()
            .iter()
            .any(|key| self.root().user_turn(key.turn).is_some());
        if !shown {
            return Err(format!(
                "{LOST}, and the reopened session does not show the prompt\n{MAY_STILL_RUN}\n{}",
                self.resume_command()
            ));
        }
        // The reply to the prompt may never come, and the Snapshot holds all it committed.
        self.submission = Submission::Accepted(self.follow.replicas().seq());
        self.changed()?;
        if self.interrupted {
            if self.is_taken_over() {
                // The Cancel's answer went with the connection, and the work left is not ours.
                self.cancel = None;
            } else if self.cancelling() {
                self.resend_cancel()?;
            }
        }
        Ok(())
    }

    /// Waits for the Daemon and opens the Session on it, unless a Ctrl-C ends the wait.
    fn reopen(&mut self, inbox: &Inbox) -> Result<Seated, String> {
        let reach = self.reach.as_ref().ok_or(LOST)?;
        let open = OpenParams {
            start: OpenStart::Resume {
                id: self.root().id(),
            },
            ..reach.open.clone()
        };
        let done = inbox.feed.clone();
        let _reopening =
            miso_client::reopen(reach.target.clone(), open, reach.patience, move |outcome| {
                let _ = done.send(Input::Reopened(Box::new(outcome)));
            })
            .map_err(|error| format!("{LOST} and could not connect again: {error}"))?;
        loop {
            match inbox.inputs.recv().map_err(|_| LOST)? {
                Input::Reopened(outcome) => {
                    return outcome.map_err(|error| self.not_reopened(&error));
                }
                Input::Interrupt => {
                    self.interrupted = true;
                    return Err(STOPPED.into());
                }
                // Nothing follows the drop on the old connection.
                Input::Daemon(_) => {}
            }
        }
    }

    fn not_reopened(&self, error: &ConnectError) -> String {
        let failed = format!("{LOST} and could not connect again: {error}");
        match error {
            // A Session the Daemon does not hold runs nothing.
            ConnectError::NotFound(_) => failed,
            _ => format!("{failed}\n{MAY_STILL_RUN}\n{}", self.resume_command()),
        }
    }
}
