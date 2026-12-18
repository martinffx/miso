//! The one live error a failed log write produces: how a failure the writer hit, in the
//! foreground or the background, is published, and how the loop watches for one it has not seen.

use super::LiveSession;
use crate::agent::protocol::AgentError;
use crate::agent::types::LiveChange;
use crate::session_store::log::LogError;
use tokio::sync::watch;
use uuid::Uuid;

/// What the one live error of a failed log write says. A Client that follows the Session tells it
/// by this text: a Session that is no longer being saved sends it no more lines.
pub(crate) const LOG_WRITE_FAILED: &str =
    "The session log could not be written; this Session is no longer being saved.";

impl LiveSession {
    pub(crate) fn report_write_failure(&mut self, error: &LogError) {
        tracing::warn!(%error, session = %self.session.id(), "failed to write the session log");
        self.publish_write_failure();
    }

    /// Reports a failure the writer hit in the background, after a batch was already acknowledged
    /// on enqueue, once. Nothing is written: the log is already poisoned. A failure tagged with
    /// another Session is from a log this Session left behind (a `/new` racing its old writer's
    /// close), so it is ignored rather than blamed on the fresh Session. It is cleared only if the
    /// slot still holds that stale entry, so a newer failure that replaced it is never suppressed.
    pub(crate) fn report_background_write_failure(
        &mut self,
        generation: u64,
        session_id: Uuid,
        message: &str,
    ) {
        if session_id != self.session.id() {
            self.write_failure.send_if_modified(|slot| match slot {
                Some((stored_generation, stored_session, _))
                    if *stored_session == session_id && *stored_generation <= generation =>
                {
                    *slot = None;
                    true
                }
                _ => false,
            });
            return;
        }
        tracing::warn!(message, session = %self.session.id(), "the session log failed in the background");
        self.publish_write_failure();
    }

    /// Publishes the one live error a failed log write produces, whatever reported it.
    fn publish_write_failure(&mut self) {
        if !std::mem::replace(&mut self.write_failure_reported, true) {
            // No events, so this commit writes nothing and cannot fail again.
            let mut draft = self.draft();
            draft.emit(LiveChange::Error(Some(AgentError::Other(
                LOG_WRITE_FAILED.into(),
            ))));
            let _ = self.commit(draft);
        }
    }

    /// A receiver for the writer's background failure, once. A clone starts having seen the
    /// current value, so only failures after it was taken would wake it; a failure already
    /// published before the loop subscribed is marked changed, so it is reported rather than
    /// missed.
    pub(crate) fn failure_watcher(&self) -> watch::Receiver<Option<(u64, Uuid, String)>> {
        let mut receiver = self.write_failure.subscribe();
        if receiver.borrow().is_some() {
            receiver.mark_changed();
        }
        receiver
    }

    /// Test support: a clonable handle on the open log's writer seam, for a test that must inject
    /// a failure after this Live Session has moved into a running loop.
    #[cfg(test)]
    pub(crate) fn writer_faults_for_test(&self) -> crate::session_store::log::WriterFaults {
        self.log_for_test().writer_faults_for_test()
    }

    /// Test support: waits for the flush barrier off the async path, so a harness constructor that
    /// already armed a fault can first let an earlier batch land.
    #[cfg(test)]
    pub(crate) fn flush_blocking_for_test(&self) -> Result<(), LogError> {
        match super::lock(&self.flusher).clone() {
            Some(flusher) => flusher.flush(),
            None => Ok(()),
        }
    }
}
