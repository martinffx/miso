//! Best-effort background saving for a `LiveSession`.
//!
//! The saver follows a private watch channel (never the public one, or `closed()` would wait
//! on it forever). Every publish wakes it; it writes only when the durable part of the Session
//! changed, and changes published during a write coalesce into the next one.

use super::ActiveRecord;
use crate::agent::types::Session;
use crate::session_store::{SessionRecord, SessionStore, SessionStoreError};
use chrono::Utc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// What the loop and Drop share, behind one lock so two writes never interleave.
pub(super) struct Saved {
    store: SessionStore,
    active_record: Option<ActiveRecord>,
    last_saved: Option<Session>,
    /// The published revision that was current when `last_saved` was written. A publish at or
    /// below it is never written, so a stale publish cannot overwrite a newer direct write.
    saved_revision: Option<u64>,
    writes: u64,
    /// A record for the current root Session exists in the store.
    on_disk: bool,
}

impl Saved {
    pub(super) fn reset_record(&mut self) {
        self.active_record = None;
        self.on_disk = false;
    }

    /// Writes `session`'s durable snapshot, whatever was saved before.
    pub(super) fn write(
        &mut self,
        session: &Session,
        published_revision: u64,
    ) -> Result<(), SessionStoreError> {
        let now = Utc::now();
        let active_record = self.active_record.get_or_insert_with(|| ActiveRecord {
            created_at: now,
            branch: self.store.project_branch().map(str::to_string),
        });
        self.store.write(&SessionRecord::new(
            active_record.branch.clone(),
            active_record.created_at,
            now,
            session.durable_snapshot(),
        ))?;
        self.last_saved = Some(session.clone());
        self.saved_revision = Some(published_revision);
        self.on_disk = true;
        self.writes += 1;
        Ok(())
    }

    /// Writes unless nothing durable changed or the Session is an empty root. A failure is
    /// logged and retried on the next change.
    pub(super) fn write_if_dirty(&mut self, session: &Session) {
        let revision = session.live().revision();
        if self.saved_revision.is_some_and(|saved| revision <= saved) {
            return;
        }
        if session.is_root_without_turns() {
            // A root that lost its last turn (a rejected first submission) must not stay
            // resumable as the stale record it was last saved as, so the record goes.
            if self.on_disk {
                match self.store.remove(session.id()) {
                    Ok(()) => {
                        self.on_disk = false;
                        self.last_saved = None;
                        self.saved_revision = Some(revision);
                    }
                    Err(error) => {
                        tracing::warn!(%error, session = %session.id(), "failed to remove an empty session record");
                    }
                }
            }
            return;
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
        if let Err(error) = self.write(session, revision) {
            tracing::warn!(%error, session = %session.id(), "failed to save session");
        }
    }

    pub(super) fn mark_saved(&mut self, session: &Session) {
        self.last_saved = Some(session.clone());
        self.saved_revision = Some(session.live().revision());
        self.on_disk = !session.is_root_without_turns();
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
}

impl Saver {
    /// Spawns the loop when a tokio runtime is running; without one, only `Drop` and direct writes save.
    pub(super) fn start(
        store: SessionStore,
        active_record: Option<ActiveRecord>,
        initial: &Session,
    ) -> Self {
        let shared = Arc::new(Mutex::new(Saved {
            store,
            active_record,
            last_saved: None,
            saved_revision: None,
            writes: 0,
            on_disk: false,
        }));
        let (feed, receiver) = watch::channel(initial.clone());
        let task = tokio::runtime::Handle::try_current()
            .ok()
            .map(|handle| handle.spawn(run(receiver, Arc::clone(&shared))));
        Self { shared, feed, task }
    }

    pub(super) fn flush_handle(&self) -> FlushHandle {
        FlushHandle {
            shared: Arc::clone(&self.shared),
            latest: self.feed.subscribe(),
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
    latest: watch::Receiver<Session>,
}

impl FlushHandle {
    /// Returns once the latest published Session's durable state is written. Takes the saver's
    /// own lock, so it also waits out a write already in flight.
    pub async fn flush(&self) {
        let session = self.latest.borrow().clone();
        let shared = Arc::clone(&self.shared);
        let _ = tokio::task::spawn_blocking(move || lock(&shared).write_if_dirty(&session)).await;
    }
}

fn lock(shared: &Mutex<Saved>) -> MutexGuard<'_, Saved> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn run(mut receiver: watch::Receiver<Session>, shared: Arc<Mutex<Saved>>) {
    while receiver.changed().await.is_ok() {
        let session = receiver.borrow_and_update().clone();
        let shared = Arc::clone(&shared);
        let _ = tokio::task::spawn_blocking(move || lock(&shared).write_if_dirty(&session)).await;
    }
}
