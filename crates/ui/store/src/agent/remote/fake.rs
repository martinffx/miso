//! A fake Daemon connection: a queue of what "arrives" and a record of what was sent.

use super::{DaemonConnection, Reconnected, Unwritten};
use miso_client::Inbound;
use miso_client::{ClientMessage, OpenParams, Snapshot};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
struct Wire {
    arriving: VecDeque<Inbound>,
    sent: Vec<ClientMessage>,
    stopped: bool,
    /// What the next reconnects answer, and the opens they were asked for.
    reconnecting: VecDeque<Reconnected>,
    reopened: Vec<OpenParams>,
    /// What the next wakes answer, and the opens they were asked for.
    waking: VecDeque<Reconnected>,
    woken: Vec<OpenParams>,
    /// Every write is refused locally, as one over the line limit is.
    refusing: bool,
    /// How many more writes go out before every one is refused locally.
    refuse_after: Option<usize>,
}

/// A handle the test keeps while the store owns a clone.
#[derive(Clone, Default)]
pub struct FakeConnection(Arc<Mutex<Wire>>);

impl FakeConnection {
    fn wire(&self) -> MutexGuard<'_, Wire> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `inbound` arrive at the next drain.
    pub fn arrive(&self, inbound: Inbound) {
        self.wire().arriving.push_back(inbound);
    }

    /// Everything the store sent, oldest first.
    pub fn sent(&self) -> Vec<ClientMessage> {
        self.wire().sent.clone()
    }

    /// Makes the next reconnect answer `answer`, on a Daemon of no particular build.
    pub fn reconnects_with(&self, answer: Result<Snapshot, String>) {
        self.reconnects_with_version(answer, semver::Version::new(0, 0, 0));
    }

    /// Makes the next reconnect answer `answer` on a Daemon built as `version`.
    pub fn reconnects_with_version(
        &self,
        answer: Result<Snapshot, String>,
        version: semver::Version,
    ) {
        self.wire().reconnecting.push_back(reached(answer, version));
    }

    /// Makes the next reconnect be refused as too old.
    pub fn refuses_as_too_old(&self) {
        self.wire().reconnecting.push_back(too_old());
    }

    /// The user stops the Daemon as the next reconnect connects to it.
    pub fn stops_at_the_next_reconnect(&self) {
        self.wire().reconnecting.push_back(Reconnected::Stopped);
    }

    /// The opens each reconnect was asked for, oldest first.
    pub fn reopened(&self) -> Vec<OpenParams> {
        self.wire().reopened.clone()
    }

    /// The connection has dropped: every send fails.
    pub fn stop(&self) {
        self.wire().stopped = true;
    }

    /// Makes the next wake answer `answer`, on a Daemon of no particular build.
    pub fn wakes_with(&self, answer: Result<Snapshot, String>) {
        self.wakes_with_version(answer, semver::Version::new(0, 0, 0));
    }

    /// Makes the next wake answer `answer` on a Daemon built as `version`.
    pub fn wakes_with_version(&self, answer: Result<Snapshot, String>, version: semver::Version) {
        self.wire().waking.push_back(reached(answer, version));
    }

    /// Makes the next wake be refused as too old.
    pub fn refuses_wake_as_too_old(&self) {
        self.wire().waking.push_back(too_old());
    }

    /// The user stops the Daemon as the next wake connects to it.
    pub fn stops_at_the_next_wake(&self) {
        self.wire().waking.push_back(Reconnected::Stopped);
    }

    /// The opens each wake was asked for, oldest first.
    pub fn woken(&self) -> Vec<OpenParams> {
        self.wire().woken.clone()
    }

    /// Every write is refused locally, as one over the line limit is: the socket stays up, so
    /// neither a drop nor a reconnect settles what was refused.
    pub fn refuses_writes(&self) {
        self.wire().refusing = true;
    }

    /// The next `writes` go out, and every one after them is refused locally. Lets a test let the
    /// request a wake opens respond and then refuse the one that matters.
    pub fn refuses_writes_after(&self, writes: usize) {
        self.wire().refuse_after = Some(writes);
    }

    /// Writes go out again after a refusal.
    pub fn allows_writes(&self) {
        self.wire().refuse_after = None;
        self.wire().refusing = false;
    }
}

impl DaemonConnection for FakeConnection {
    fn send(&self, message: &ClientMessage) -> Result<(), Unwritten> {
        let mut wire = self.wire();
        if wire.stopped {
            return Err(Unwritten::Dropped);
        }
        if wire.refusing {
            return Err(Unwritten::Refused(
                "the message is over the line limit".into(),
            ));
        }
        match wire.refuse_after.as_mut() {
            Some(remaining) if *remaining == 0 => {
                return Err(Unwritten::Refused(
                    "the message is over the line limit".into(),
                ));
            }
            Some(remaining) => *remaining -= 1,
            None => {}
        }
        wire.sent.push(message.clone());
        Ok(())
    }

    fn drain(&self) -> Vec<Inbound> {
        self.wire().arriving.drain(..).collect()
    }

    fn reconnect(&self, open: &OpenParams) -> Reconnected {
        let mut wire = self.wire();
        wire.reopened.push(open.clone());
        match wire.reconnecting.pop_front() {
            Some(answer) => {
                wire.stopped = !matches!(answer, Reconnected::Attached { .. });
                answer
            }
            None => Reconnected::Failed(io::ErrorKind::NotConnected.into()),
        }
    }

    fn wake(&self, open: &OpenParams) -> Reconnected {
        let mut wire = self.wire();
        wire.woken.push(open.clone());
        match wire.waking.pop_front() {
            Some(answer) => {
                wire.stopped = !matches!(answer, Reconnected::Attached { .. });
                answer
            }
            None => Reconnected::Failed(io::Error::other("the daemon would not start")),
        }
    }
}

/// What connecting answers for `answer`, on a Daemon built as `version`.
fn reached(answer: Result<Snapshot, String>, version: semver::Version) -> Reconnected {
    match answer {
        Ok(snapshot) => Reconnected::Attached {
            snapshot: Box::new(snapshot),
            daemon: version,
            modes: ["code", "plan", "review"].map(str::to_owned).into(),
        },
        Err(error) => Reconnected::Failed(io::Error::other(error)),
    }
}

fn too_old() -> Reconnected {
    Reconnected::TooOld("this miso is too old".into())
}
