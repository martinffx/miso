//! When the Runtime asks for a Git Snapshot: once at startup and once each time work ends, with
//! at most one probe running and requests made meanwhile collapsed into a single rerun.

use std::path::PathBuf;
use std::time::Duration;

use super::Runtime;
use crate::ui::realm::git_probe;
use crate::ui::realm::terminal::MisoTerminal;
use crate::ui::store::turn::{ShownTurn, TurnAction, TurnSummary};
use crate::ui::store::ui::UiAction;
use crate::ui::views::footer::GitSnapshot;

impl<T: MisoTerminal> Runtime<T> {
    /// Asks for a fresh Git Snapshot, once, when work ended: the summary shown went from active
    /// to settled, or the Session's own summary did while no interruption is held. The second
    /// covers work that ends under an error shown over it. The cursors are `last_shown` and
    /// `last_own`; an interruption was probed when it was shown, so the cancelled run draining
    /// afterwards probes nothing more.
    pub(super) fn probe_when_work_ends(&mut self) {
        let ShownTurn { summary, own, .. } = self.shown_turn();
        let (last_shown, last_own, held) = self.ui.borrow().select(|state| {
            (
                state.turn.last_shown.clone(),
                state.turn.last_own.clone(),
                state.turn.hold.is_some(),
            )
        });
        if last_shown == summary && last_own == own {
            return;
        }
        let drained = held || last_shown == TurnSummary::Interrupted;
        let ended = last_shown.ends_work_when_replaced_by(&summary)
            || (!drained && last_own.ends_work_when_replaced_by(&own));
        self.dispatch_turn(TurnAction::Seen {
            shown: summary,
            own,
        });
        if ended {
            self.request_git_probe();
        }
    }

    /// Ask for a fresh Git Snapshot. At most one probe runs; requests made while
    /// it runs collapse into a single rerun.
    pub(super) fn request_git_probe(&mut self) {
        if self.git_schedule.request() {
            self.start_git_probe();
        }
    }

    /// Starts one probe: the Daemon's, of the Session's Workspace Root, when the Agent is behind
    /// one, else this process's own, of the directory it was launched in.
    fn start_git_probe(&mut self) {
        if self.agent.borrow_mut().probe_git() {
            return;
        }
        let Some(probe) = self.git_probe.clone() else {
            return;
        };
        let root = PathBuf::from(&self.selection_metadata.current_working_directory);
        let timeout = Duration::from_millis(self.selection_metadata.file_reference_git_timeout_ms);
        git_probe::spawn(probe, root, timeout, self.background_tx.clone());
    }

    /// Lands the Daemon's answer to the probe it was asked for, where a local probe's lands.
    pub(super) fn take_daemon_git(&mut self) {
        let answer = self.agent.borrow_mut().take_git();
        if let Some(snapshot) = answer {
            self.git_probe_finished(snapshot);
        }
    }

    pub(super) fn git_probe_finished(&mut self, snapshot: Option<GitSnapshot>) {
        // A failed or timed-out probe keeps the last snapshot on screen.
        if let Some(snapshot) = snapshot {
            self.ui.borrow_mut().dispatch(UiAction::Git(snapshot));
        }
        if self.git_schedule.finished() {
            self.start_git_probe();
        }
    }
}
