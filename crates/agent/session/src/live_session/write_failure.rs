//! The one live error a failed log write produces: how a failure the writer hit, in the
//! foreground or the background, is published, and how the loop watches for one it has not seen.

use super::LiveSession;
use crate::session_store::log::LogError;
use miso_core::protocol::AgentError;
use miso_core::session_log::LOG_WRITE_FAILED;
use miso_core::types::LiveChange;
use tokio::sync::watch;
use uuid::Uuid;

impl LiveSession {
    pub fn report_write_failure(&mut self, error: &LogError) {
        tracing::warn!(%error, session = %self.history.state().id(), "failed to write the session log");
        self.publish_write_failure();
    }

    /// Reports a failure the writer hit in the background, after a batch was already acknowledged
    /// on enqueue, once. Nothing is written: the log is already poisoned. A failure of any log but
    /// the open one is ignored: a deleted log's writer can still fail after it was let go.
    pub fn report_background_write_failure(&mut self, generation: u64, message: &str) {
        if self.log().is_none() || generation != self.log_generation {
            return;
        }
        tracing::warn!(generation, message, session = %self.history.state().id(), "the session log failed in the background");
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
    pub fn failure_watcher(&self) -> watch::Receiver<Option<(u64, Uuid, String)>> {
        let mut receiver = self.write_failure.subscribe();
        if receiver.borrow().is_some() {
            receiver.mark_changed();
        }
        receiver
    }

    /// Test support: a clonable handle on the open log's writer seam, for a test that must inject
    /// a failure after this Live Session has moved into a running loop.
    #[cfg(any(test, feature = "test-support"))]
    pub fn writer_faults_for_test(&self) -> crate::session_store::log::WriterFaults {
        self.log_for_test().writer_faults_for_test()
    }

    /// Test support: waits for the flush barrier off the async path, so a harness constructor that
    /// already armed a fault can first let an earlier batch land.
    #[cfg(any(test, feature = "test-support"))]
    pub fn flush_blocking_for_test(&self) -> Result<(), LogError> {
        match super::lock(&self.flusher).clone() {
            Some(flusher) => flusher.flush(),
            None => Ok(()),
        }
    }
}
