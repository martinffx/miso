//! A daemon root's close: the loop decides when it has nothing left to do and no Client holds it.
//!
//! Only the loop sees all of it. A rule computed from the Session in another task cannot see the
//! loop's private start latch or its command queue, so it could close a root between a turn
//! ending and the next call starting. The registry only confirms the decision, under its own
//! lock.
use crate::command::Command;
use miso_session::LiveSession;
use tokio::sync::{mpsc, watch};

/// The registry's side of a close. It takes the roots lock; if this root's slot is still the live
/// one and no seat is held, it marks the slot Closing and returns true, else false.
pub(crate) type CloseHandshake = Box<dyn FnMut() -> bool + Send>;

/// The registry's side of a root's end: told whether the Session's last changes reached the disk
/// as its loop closed, before the root's slot is released.
pub(crate) type CloseRecord = Box<dyn FnMut(bool) + Send>;

/// How a daemon root's loop closes itself.
pub struct RootClose {
    /// How many Clients hold the root.
    seats: watch::Receiver<usize>,
    handshake: CloseHandshake,
    /// Told the close's outcome; nothing when no one asked.
    record: Option<CloseRecord>,
}

impl RootClose {
    pub fn new(seats: watch::Receiver<usize>, handshake: CloseHandshake) -> Self {
        Self {
            seats,
            handshake,
            record: None,
        }
    }

    /// Has `record` hear whether the Session's last changes reached the disk as the loop closed.
    pub fn with_record(mut self, record: CloseRecord) -> Self {
        self.record = Some(record);
        self
    }

    /// Reports whether the Session's last changes reached the disk. Called once, when the loop
    /// has closed its Live Session.
    pub(super) fn report_saved(&mut self, saved: bool) {
        if let Some(record) = self.record.as_mut() {
            record(saved);
        }
    }

    /// Whether the root has nothing left to do and nothing holds it: no Client, provider call,
    /// queued command or executing work, and the registry agrees. Checked after the loop had its
    /// chance to start a call, so a start latch or a child's Wake it could not act on holds
    /// nothing; a running tool is executing, as is a call under Review, while a call parked on an
    /// approval, a question or a plan review is not, so a parked root closes. When it is true the
    /// registry has marked the root Closing, so the loop must now end.
    pub(super) fn ready(
        &mut self,
        live: &LiveSession,
        idle: bool,
        commands: &mpsc::UnboundedReceiver<Command>,
    ) -> bool {
        self.would_close(live, idle, commands) && (self.handshake)()
    }

    /// `ready` without the registry's confirmation, so the root is not marked Closing.
    pub(super) fn would_close(
        &self,
        live: &LiveSession,
        idle: bool,
        commands: &mpsc::UnboundedReceiver<Command>,
    ) -> bool {
        *self.seats.borrow() == 0
            && idle
            && commands.is_empty()
            && !live.feed_handle().children().any_executing()
    }

    /// Resolves when a Client takes or gives up a seat, so the loop checks again; never resolves
    /// for a loop that has no `RootClose`.
    pub(super) async fn seats_changed(close: &mut Option<Self>) {
        if let Some(close) = close
            && close.seats.changed().await.is_ok()
        {
            return;
        }
        std::future::pending().await
    }
}
