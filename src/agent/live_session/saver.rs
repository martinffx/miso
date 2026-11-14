//! Best-effort background saving for a `LiveSession`.
//!
//! The saver follows a private watch channel (never the public one, or `closed()` would wait
//! on it forever). Every publish wakes it; it always writes the latest published Session, read
//! under the saver lock, and only when the durable part changed, so a stale value can never be
//! written over a newer one. Changes published during a write coalesce into the next one.

use super::ActiveRecord;
use crate::agent::types::Session;
use crate::session_store::{SessionRecord, SessionStore, SessionStoreError};
use chrono::Utc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
#[cfg(test)]
use tokio::sync::Notify;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Test seam: the loop signals `.0` after a wake and waits for `.1` before taking the lock.
#[cfg(test)]
pub(super) type WakeGap = Arc<Mutex<Option<(Arc<Notify>, Arc<Notify>)>>>;
/// Test seam: runs in `begin_new_session` between the saver-lock release and the fresh publish.
#[cfg(test)]
pub(super) type ClearGap = Mutex<Option<Box<dyn FnOnce(&Saver) + Send>>>;

/// What the loop and Drop share, behind one lock so two writes never interleave.
pub(super) struct Saved {
    store: SessionStore,
    active_record: Option<ActiveRecord>,
    last_saved: Option<Session>,
    /// Reads the saver's own view of the feed: what `write_latest` writes. Holding the receiver
    /// behind a closure keeps `Session` out of the auto-trait (`Send`) walk over `LiveSession`,
    /// which otherwise overflows the compiler's recursion limit in `subagents::launch`.
    latest: Box<dyn Fn() -> Session + Send>,
    writes: u64,
}

impl Saved {
    /// Forgets the record of the Session being replaced. The caller feeds the fresh Session
    /// before releasing the lock, so no later write sees the old one.
    pub(super) fn reset_record(&mut self) {
        self.active_record = None;
        self.last_saved = None;
    }

    /// Writes `session`'s durable snapshot, whatever was saved before.
    pub(super) fn write(&mut self, session: &Session) -> Result<(), SessionStoreError> {
        let now = Utc::now();
        let active_record = self.active_record.get_or_insert_with(|| ActiveRecord {
            created_at: now,
            branch: self.store.project_branch().map(str::to_string),
        });
        self.store.write(&SessionRecord::new(
            self.store.origin().clone(),
            active_record.branch.clone(),
            active_record.created_at,
            now,
            session.durable_snapshot(),
        ))?;
        self.last_saved = Some(session.clone());
        self.writes += 1;
        Ok(())
    }

    /// Writes the latest published Session unless nothing durable changed or it is an empty
    /// root. A failure is logged and retried on the next change.
    pub(super) fn write_latest(&mut self) {
        let session = (self.latest)();
        if session.is_root_without_turns() {
            // A root with no turns is never written as a new record. One that lost its last
            // turn (a rejected first submission) must not stay resumable as the stale record it
            // was last saved as, so an existing record is rewritten to hold the Pending
            // Restorations (a saver that coalesced past the rejection never leaves the stale
            // turn) and removed once the UI has acknowledged them.
            if self.last_saved.is_none() {
                return;
            }
            if session.pending_restorations().is_empty() {
                match self.store.remove(session.id()) {
                    Ok(()) => {
                        self.last_saved = None;
                    }
                    Err(error) => {
                        tracing::warn!(%error, session = %session.id(), "failed to remove an empty session record");
                    }
                }
                return;
            }
        }
        if self
            .last_saved
            .as_ref()
            .is_some_and(|saved| session.durable_eq(saved))
        {
            return;
        }
        // Sessions are valid by construction; this debug-only tripwire skips a broken one
        // rather than panicking in the saver or, worse, in Drop.
        if cfg!(debug_assertions) && !session.is_valid() {
            tracing::warn!(session = %session.id(), "not saving an invalid session");
            return;
        }
        if let Err(error) = self.write(&session) {
            tracing::warn!(%error, session = %session.id(), "failed to save session");
        }
    }

    /// Records that `session` is what the store holds: a turnless root a recovery wrote, or a
    /// first write that failed and must not be retried.
    pub(super) fn mark_saved(&mut self, session: &Session) {
        self.last_saved = Some(session.clone());
    }

    #[cfg(test)]
    pub(super) fn writes(&self) -> u64 {
        self.writes
    }
}

pub(super) struct Saver {
    shared: Arc<Mutex<Saved>>,
    feed: watch::Sender<Session>,
    task: Option<JoinHandle<()>>,
    #[cfg(test)]
    pub(super) wake_gap: WakeGap,
    #[cfg(test)]
    pub(super) clear_gap: ClearGap,
}

impl Saver {
    /// Spawns the loop when a tokio runtime is running; without one, only `Drop` and direct writes save.
    pub(super) fn start(
        store: SessionStore,
        active_record: Option<ActiveRecord>,
        initial: &Session,
    ) -> Self {
        let (feed, receiver) = watch::channel(initial.clone());
        let shared = Arc::new(Mutex::new(Saved {
            store,
            active_record,
            last_saved: None,
            latest: Box::new({
                let receiver = receiver.clone();
                move || receiver.borrow().clone()
            }),
            writes: 0,
        }));
        #[cfg(test)]
        let wake_gap = WakeGap::default();
        let task = tokio::runtime::Handle::try_current().ok().map(|handle| {
            handle.spawn(run(
                receiver,
                Arc::clone(&shared),
                #[cfg(test)]
                Arc::clone(&wake_gap),
            ))
        });
        Self {
            shared,
            feed,
            task,
            #[cfg(test)]
            wake_gap,
            #[cfg(test)]
            clear_gap: Mutex::new(None),
        }
    }

    /// Runs the test hook for the gap after `begin_new_session` releases the lock.
    #[cfg(test)]
    pub(super) fn run_clear_gap(&self) {
        let hook = self.clear_gap.lock().unwrap().take();
        if let Some(hook) = hook {
            hook(self);
        }
    }

    pub(super) fn flush_handle(&self) -> FlushHandle {
        FlushHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Tells the loop a new Session was published.
    pub(super) fn notify(&self, session: &Session) {
        self.feed.send_replace(session.clone());
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Saved> {
        lock(&self.shared)
    }

    /// Stops the loop. A write already running on the blocking pool finishes and releases
    /// the lock before the caller's own write can start.
    pub(super) fn abort(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Test-support barrier on the saver. Follows the private feed, so it is never a `SessionView`.
#[doc(hidden)]
#[derive(Clone)]
pub struct FlushHandle {
    shared: Arc<Mutex<Saved>>,
}

impl FlushHandle {
    /// Returns once the latest published Session's durable state is written. Takes the saver's
    /// own lock, so it also waits out a write already in flight.
    pub async fn flush(&self) {
        let shared = Arc::clone(&self.shared);
        let _ = tokio::task::spawn_blocking(move || lock(&shared).write_latest()).await;
    }
}

fn lock(shared: &Mutex<Saved>) -> MutexGuard<'_, Saved> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn run(
    mut receiver: watch::Receiver<Session>,
    shared: Arc<Mutex<Saved>>,
    #[cfg(test)] wake_gap: WakeGap,
) {
    while receiver.changed().await.is_ok() {
        receiver.borrow_and_update();
        #[cfg(test)]
        {
            let gap = wake_gap.lock().unwrap().take();
            if let Some((reached, proceed)) = gap {
                reached.notify_one();
                proceed.notified().await;
            }
        }
        let shared = Arc::clone(&shared);
        let _ = tokio::task::spawn_blocking(move || lock(&shared).write_latest()).await;
    }
}
