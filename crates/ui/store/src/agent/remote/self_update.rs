//! The Self-Update as the Daemon tells of it: the latest status, kept for a View to select, the
//! notices it earns, and the `update` call.

use super::{Remote, SelfUpdateParams, SelfUpdateStatus, TurnSummary};
use miso_client::{ClientCall, RpcError, ServerError};
use miso_core::config::SelfUpdateSetting;
use miso_core::protocol::RequestId;
use semver::Version;
use std::collections::HashSet;
use uuid::Uuid;

/// How the latest status reached the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// The first one since this Miso started.
    AtLaunch,
    /// A later one the Daemon sent by itself.
    Since,
    /// The answer to `/update`.
    Asked,
}

/// Where the Daemon's Self-Update stands, as last told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdate {
    pub status: SelfUpdateStatus,
    pub heard: Heard,
}

#[derive(Default)]
pub(super) struct SelfUpdates {
    latest: Option<SelfUpdate>,
    /// Whether any status came since this Miso started, which a stop does not forget.
    heard: bool,
    /// The `/update` check waiting for its answer.
    asked: Option<RequestId>,
    /// The versions whose failed install was shown.
    failed: HashSet<Version>,
    /// The release to ask about, waiting for the next frame.
    offer: Option<Version>,
}

impl SelfUpdates {
    /// The Daemon stopped: where it stood is not known any more.
    pub(super) fn forget(&mut self) {
        self.latest = None;
        self.offer = None;
    }

    fn keep(&mut self, status: SelfUpdateStatus, heard: Heard) {
        self.heard = true;
        self.latest = Some(SelfUpdate { status, heard });
    }

    /// The notice for `status`, if it has one. A failure has one once for each version.
    fn notice(&mut self, status: &SelfUpdateStatus) -> Option<TurnSummary> {
        let notice = match status {
            SelfUpdateStatus::Current | SelfUpdateStatus::Installing { .. } => return None,
            SelfUpdateStatus::Available { version } => available(version),
            SelfUpdateStatus::Installed { version } => format!(
                "miso {version} is installed and starts when no command is running \
                 · /restart to switch now"
            ),
            // An error, as that row wraps and the reason says what to do.
            SelfUpdateStatus::Failed { version, reason } => {
                return self.failed.insert(version.clone()).then(|| {
                    TurnSummary::Error(format!("Could not update to miso {version}: {reason}"))
                });
            }
        };
        Some(TurnSummary::Notice(notice))
    }
}

fn available(version: &Version) -> String {
    format!("miso {version} is available · /update")
}

impl Remote {
    pub(in crate::agent) fn self_update(&self) -> Option<&SelfUpdate> {
        self.self_update.latest.as_ref()
    }

    pub(in crate::agent) fn send_self_update(&mut self, params: SelfUpdateParams) -> bool {
        let id = Uuid::new_v4();
        let check = matches!(params, SelfUpdateParams::Check);
        if self.write(id, ClientCall::SelfUpdate(params)).is_err() {
            self.queue_notice(TurnSummary::Error(
                "could not ask the daemon about updates".into(),
            ));
            return false;
        }
        if check {
            self.self_update.asked = Some(id);
        }
        true
    }

    /// The release to ask about, once. Its notice, if still waiting, goes: the prompt says it.
    pub(in crate::agent) fn take_update_offer(&mut self) -> Option<Version> {
        let version = self.self_update.offer.take()?;
        if self.notice == Some(TurnSummary::Notice(available(&version))) {
            self.notice = None;
        }
        Some(version)
    }

    /// The `update/status` notification.
    pub(super) fn self_update_told(&mut self, status: SelfUpdateStatus) {
        let asks = (self.session().live().config())
            .is_some_and(|config| config.saved.update == SelfUpdateSetting::Ask);
        let updates = &mut self.self_update;
        if updates.latest.as_ref().is_some_and(|l| l.status == status) {
            return;
        }
        let heard = if updates.heard {
            Heard::Since
        } else {
            Heard::AtLaunch
        };
        // Only what was there at launch asks by itself: nothing takes the keyboard later.
        if let SelfUpdateStatus::Available { version } = &status
            && heard == Heard::AtLaunch
            && asks
        {
            updates.offer = Some(version.clone());
        }
        let notice = updates.notice(&status);
        updates.keep(status, heard);
        if let Some(notice) = notice {
            self.queue_notice(notice);
        }
    }

    /// The answer to `update`. Only a check's is read: what an install or a skip changes comes as
    /// a status. `/update` always says something, also what was said before.
    pub(super) fn self_update_answered(&mut self, id: RequestId, status: SelfUpdateStatus) {
        if self
            .self_update
            .asked
            .take_if(|asked| *asked == id)
            .is_none()
        {
            return;
        }
        if let SelfUpdateStatus::Failed { version, .. } = &status {
            self.self_update.failed.remove(version);
        }
        // Here, not on a change of status: a second `/update` asks again about the same release.
        if let SelfUpdateStatus::Available { version } = &status {
            self.self_update.offer = Some(version.clone());
        }
        let notice = self.self_update.notice(&status).unwrap_or_else(|| {
            TurnSummary::Notice(match &status {
                SelfUpdateStatus::Installing { version } => {
                    format!("miso {version} is being installed")
                }
                _ => "miso is up to date".into(),
            })
        });
        self.self_update.keep(status, Heard::Asked);
        self.queue_notice(notice);
    }

    /// Whether `id` was the `/update` check, which the Daemon then refused: says why.
    pub(super) fn self_update_refused(&mut self, id: RequestId, error: &RpcError) -> bool {
        if self
            .self_update
            .asked
            .take_if(|asked| *asked == id)
            .is_none()
        {
            return false;
        }
        // The Daemon's own reason stands by itself; anything else, as from an old Daemon, does not.
        let reason = match error {
            RpcError::Server(ServerError::Io { message }) => message.clone(),
            other => format!("could not check for an update: {other}"),
        };
        self.queue_notice(TurnSummary::Error(reason));
        true
    }
}

#[cfg(test)]
mod tests;
