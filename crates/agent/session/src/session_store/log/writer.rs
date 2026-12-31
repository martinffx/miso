//! The writer thread of a Session Log: appends what was committed, in order, and syncs it.

use super::{Message, Seam};
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use tokio::sync::watch;
use uuid::Uuid;

/// The writer thread's state.
pub(super) struct Writer {
    pub(super) file: File,
    /// End of the last commit written completely.
    pub(super) good_offset: u64,
    pub(super) poisoned: Arc<AtomicBool>,
    /// Told once when the log is poisoned, so the Live Session can surface a failure that no
    /// commit observed. Tagged with the log's generation and the Session that owns it, since the
    /// receiver outlives a deleted log.
    pub(super) failure: watch::Sender<Option<(u64, Uuid, String)>>,
    /// The Session this log belongs to, carried into the failure notification.
    pub(super) session_id: Uuid,
    /// Orders this writer against every other writer sharing `failure`: a newer generation
    /// replaces an older unread failure, never the reverse.
    pub(super) generation: u64,
    pub(super) seam: Arc<Seam>,
    /// The directory to sync before the first batch: the log's file was created by this open.
    pub(super) sync_dir: Option<PathBuf>,
}

impl Writer {
    pub(super) fn run(mut self, receiver: Receiver<Message>) {
        if let Some(dir) = self.sync_dir.take()
            && let Err(error) = File::open(&dir).and_then(|dir| self.seam.sync_dir(&dir))
        {
            tracing::warn!(%error, "could not sync the session directory");
        }
        let mut unsynced = false;
        while let Ok(first) = receiver.recv() {
            #[cfg(any(test, feature = "test-support"))]
            while self.seam.paused.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let mut sync_due = false;
            let mut stopping = false;
            let mut discarding = false;
            let mut acks = Vec::new();
            let mut next = Some(first);
            // Everything already queued is written before one fsync covers it.
            while let Some(message) = next.take().or_else(|| receiver.try_recv().ok()) {
                match message {
                    Message::Batch {
                        bytes,
                        sync,
                        _saving,
                    } => {
                        if self.poisoned.load(Ordering::SeqCst) {
                            continue;
                        }
                        match self.write(&bytes) {
                            Ok(()) => {
                                unsynced = true;
                                sync_due |= sync;
                            }
                            Err(error) => self.poison(&error),
                        }
                    }
                    // A barrier covers what came before it: healthy now says whether all of it was
                    // written, and the sync below says whether it reached the disk.
                    Message::Flush(ack) => {
                        acks.push((ack, !self.poisoned.load(Ordering::SeqCst)));
                    }
                    Message::Stop => stopping = true,
                    Message::Discard => discarding = true,
                }
                if discarding {
                    // The file is going; what was written before each barrier is as good as it gets.
                    for (ack, healthy) in acks {
                        let _ = ack.send(healthy);
                    }
                    return;
                }
            }
            // After a failed write the log is cut back to its last good line, which the barriers
            // before the failure still need synced.
            let mut synced = true;
            if unsynced && (sync_due || !acks.is_empty()) {
                match self.seam.sync(&self.file) {
                    Ok(()) => unsynced = false,
                    Err(error) => {
                        synced = false;
                        self.poison(&error);
                    }
                }
            }
            for (ack, healthy) in acks {
                let _ = ack.send(healthy && synced);
            }
            if stopping {
                break;
            }
        }
        if unsynced && !self.poisoned.load(Ordering::SeqCst) {
            let _ = self.seam.sync(&self.file);
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        if self.seam.fail_next_write.load(Ordering::SeqCst)
            && self
                .seam
                .writes_before_failure
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_err()
            && self.seam.fail_next_write.swap(false, Ordering::SeqCst)
        {
            self.file.write_all(&bytes[..bytes.len() / 2])?;
            return Err(io::Error::other("injected write failure"));
        }
        self.file.write_all(bytes)?;
        self.good_offset += bytes.len() as u64;
        Ok(())
    }

    /// Drops any torn bytes so the log ends at its last good line, then refuses later writes.
    fn poison(&mut self, error: &io::Error) {
        tracing::error!(%error, "writing the session log failed; the log is poisoned");
        let restored = self.file.set_len(self.good_offset).and_then(|()| {
            self.file
                .seek(SeekFrom::Start(self.good_offset))
                .map(|_| ())
        });
        if let Err(error) = restored {
            tracing::error!(%error, "could not truncate the session log to its last good line");
        }
        // Publish only when this writer is newer than whatever failure is already in the slot:
        // a stale writer must not stand in for, or overwrite, a newer Session's failure.
        let generation = self.generation;
        let session_id = self.session_id;
        let message = error.to_string();
        self.failure.send_if_modified(|slot| {
            if matches!(slot, Some((stored, _, _)) if *stored >= generation) {
                return false;
            }
            *slot = Some((generation, session_id, message.clone()));
            true
        });
        self.poisoned.store(true, Ordering::SeqCst);
    }
}
