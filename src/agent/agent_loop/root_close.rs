//! A daemon root's close: the loop decides when it has nothing left to do and no Client holds it.
//!
//! Only the loop sees all of it. A rule computed from the Session in another task cannot see the
//! loop's private Wake signal, its start latch or its command queue, so it could close a root
//! between a child's result being imported and sent, or between a turn ending and the next call
//! selecting a woken result. The registry only confirms the decision, under its own lock.
#![cfg_attr(
    not(all(test, feature = "daemon")),
    expect(
        dead_code,
        reason = "only the daemon's registry builds a RootClose, and it is not yet wired"
    )
)]

use super::LoopRole;
use super::provider_call::{CallStage, ProviderCall};
use super::root_subagents::{ChildSignal, RootSubagents};
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::Command;
use tokio::sync::{mpsc, watch};

/// The registry's side of a close. It takes the roots lock; if this root's slot is still the live
/// one and no seat is held, it marks the slot Closing and returns true, else false.
pub(crate) type CloseHandshake = Box<dyn FnMut() -> bool + Send>;

/// How a daemon root's loop closes itself.
pub(crate) struct RootClose {
    /// How many Clients hold the root.
    seats: watch::Receiver<usize>,
    handshake: CloseHandshake,
}

impl RootClose {
    pub(crate) fn new(seats: watch::Receiver<usize>, handshake: CloseHandshake) -> Self {
        Self { seats, handshake }
    }

    /// Whether the root has nothing left to do and nothing holds it: no Client, provider call,
    /// woken child result, queued command or executing work, and the registry agrees. Checked
    /// after the loop had its chance to start a call, so a start latch it could not act on holds
    /// nothing; a running tool is executing, while a call parked on an approval or a question is
    /// not, so a parked root closes. When it is true the
    /// registry has marked the root Closing, so the loop must now stop and end.
    pub(super) fn ready(
        &mut self,
        role: &LoopRole,
        live: &LiveSession,
        call: &ProviderCall,
        commands: &mpsc::UnboundedReceiver<Command>,
    ) -> bool {
        let woken = role.root_subagents().map(RootSubagents::signal) == Some(ChildSignal::Wake);
        *self.seats.borrow() == 0
            && call.stage() == CallStage::Idle
            && !woken
            && commands.is_empty()
            && !live.session().is_executing()
            && (self.handshake)()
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
