//! Following the Daemon again. After a gap in the root's feed (a lag, a close, an update that does
//! not fold) the thread asks for a Snapshot: `attach`, or `open` and then `attach` when the Daemon
//! closed the root. When the connection drops it connects once more and resumes the same Session.
//! Either way the Snapshot replaces the Replicas and is compared with what the editor was sent.
//!
//! A Session with no turns has no log to resume, so the Daemon cannot bring it back, and it is not
//! opened again under a new id: the thread ends and says to start a new thread.

use std::io;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread;

use tokio::sync::mpsc;

use super::options::Read;
use super::{Input, Owner, Stop};
use crate::threads::off_thread;
use miso_client::{
    AttachParams, Attaching, ClientCall, ClientMessage, Inbound, Load, OpenParams, OpenStart,
    Seated, ServerResult, Snapshot, SubagentParams,
};
use miso_client::{Client as Daemon, Receiving};
use miso_client::{Gap, RootLoop, Target};
use miso_core::protocol::RequestId;

/// Why a thread ended.
#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("lost the connection to the daemon")]
    Lost,
    #[error("the daemon would not reopen the session: {0}")]
    Reopen(String),
    #[error("lost the daemon and could not connect again: {0}")]
    Reconnect(String),
    #[error(
        "the daemon lost this session before it had any turns, so it cannot be resumed; start a new thread"
    )]
    NoTurns,
}

/// How to connect to the Daemon and open the thread's Session again.
pub(crate) struct Reach {
    pub(crate) target: Arc<Target>,
    /// The open that made the Session live; its start is replaced by a resume.
    pub(crate) open: OpenParams,
}

/// A Daemon connection, and how to make another.
pub(crate) struct Link {
    pub(crate) client: Daemon,
    pub(crate) reach: Reach,
}

/// Whether the root's feed is followed. Updates that arrive while a Snapshot is awaited are older
/// than it, so they are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recovery {
    Following,
    /// `open` is out under this id; the `attach` follows its answer.
    Opening(RequestId),
    Attaching(RequestId, RootLoop),
}

/// A re-attach's Snapshot, awaiting the Sessions of the Subagents it listed.
pub(super) struct Loading {
    pub(super) snapshot: Snapshot,
    pub(super) load: Attaching,
    pub(super) root_loop: RootLoop,
}

impl Owner {
    /// The root's feed cannot be followed: ask for a Snapshot.
    pub(super) fn gap(&mut self, gap: Gap) -> Result<(), Stop> {
        tracing::warn!(%gap, session = %self.id, "asking the daemon for a snapshot");
        match gap {
            Gap::Lagged | Gap::Fold(_) => {
                self.attach(RootLoop::Same);
                Ok(())
            }
            Gap::Closed => self.reopen(),
        }
    }

    /// Whether call `id` is one that recovery waits on.
    pub(super) fn recovering(&self, id: RequestId) -> bool {
        matches!(self.recovery, Recovery::Opening(asked) | Recovery::Attaching(asked, _) if asked == id)
    }

    /// The Daemon refused call `id`: if recovery waited on it, the thread cannot recover.
    pub(super) fn recovery_refused(&self, id: RequestId, why: &str) -> Result<(), Stop> {
        if self.recovering(id) {
            return Err(Failure::Reopen(why.to_owned()).into());
        }
        Ok(())
    }

    /// The Daemon answered the call recovery waited on.
    pub(super) fn recovered(&mut self, result: ServerResult) -> Result<(), Stop> {
        match (self.recovery, result) {
            (Recovery::Opening(_), ServerResult::Opened(_)) => {
                self.attach(RootLoop::LoadedAgain);
                Ok(())
            }
            (Recovery::Attaching(_, root_loop), ServerResult::Snapshot(snapshot)) => {
                // The Snapshot names the Subagents; each Session is asked for in its own message.
                let (load, asks) = Attaching::start(&snapshot);
                for (ask, subagent_id) in asks {
                    let call = ClientCall::Subagent(SubagentParams {
                        session_id: snapshot.session.id(),
                        subagent_id,
                    });
                    self.send_call(ask, call);
                }
                let mut loading = Loading {
                    snapshot: *snapshot,
                    load,
                    root_loop,
                };
                // A Snapshot that lists no Subagent needs no load: the reply is the answer.
                match loading.load.take_if_finished() {
                    Some(loaded) => {
                        let _ = self.loaded(loading, loaded)?;
                        Ok(())
                    }
                    None => {
                        self.loading = Some(loading);
                        Ok(())
                    }
                }
            }
            (_, other) => {
                Err(Failure::Reopen(format!("it answered with {other:?} instead")).into())
            }
        }
    }

    /// The Daemon answered a re-attach and every `subagent` it listed: the Snapshot replaces the
    /// Sessions, each loaded Subagent joins, and the messages held meanwhile are handed back to
    /// be read again in order. The editor is told what it lacks once every Session is in, so a
    /// Subagent's prompt is asked on the Subagent's own thread.
    pub(super) fn loaded(&mut self, loading: Loading, loaded: Load) -> Result<Vec<Inbound>, Stop> {
        let Loading {
            snapshot,
            root_loop,
            ..
        } = loading;
        let Load { subagents, held } = loaded;
        self.follow.resnapshot_of(snapshot, root_loop);
        for child in subagents {
            self.follow.load(child);
        }
        self.recovery = Recovery::Following;
        self.settle_updates()?;
        Ok(held)
    }

    /// Sends the editor what the Sessions it now follows hold for it: the updates, the
    /// acknowledgements, the prompts and the provider read.
    fn settle_updates(&mut self) -> Result<(), Stop> {
        self.send_updates()?;
        self.acknowledge();
        self.sync_requests();
        self.read_providers();
        Ok(())
    }

    fn attach(&mut self, root_loop: RootLoop) {
        let id = RequestId::new_v4();
        let call = ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: self.session(),
        });
        // A write that fails is followed by the drop, which reconnects.
        self.recovery = if self.send_call(id, call) {
            Recovery::Attaching(id, root_loop)
        } else {
            Recovery::Following
        };
    }

    fn reopen(&mut self) -> Result<(), Stop> {
        self.resumable()?;
        let id = RequestId::new_v4();
        self.recovery = if self.send_call(id, ClientCall::Open(self.resume())) {
            Recovery::Opening(id)
        } else {
            Recovery::Following
        };
        Ok(())
    }

    /// The open that resumes this thread's Session.
    fn resume(&self) -> OpenParams {
        OpenParams {
            start: OpenStart::Resume { id: self.session() },
            ..self.reach.open.clone()
        }
    }

    /// A root with no turns and no restorations has no log, so it cannot be resumed.
    fn resumable(&self) -> Result<(), Stop> {
        let root = self.follow.replicas().root();
        if root.is_root_without_turns() && root.pending_restorations().is_empty() {
            return Err(Failure::NoTurns.into());
        }
        Ok(())
    }

    /// The connection dropped: connects again, once, and resumes the Session on it. The changes of
    /// an option in flight are failed, for their replies are lost. A prompt stays open: the new
    /// Daemon continues its turn, and it ends with it, unless the Snapshot has no item of it or the
    /// root it loaded will not answer it (`RootLoop`). This Client sends nothing again.
    pub(super) async fn reconnect(&mut self) -> Result<(), Stop> {
        let lost = Failure::Lost.to_string();
        self.fail_changes(&lost);
        self.recovery = Recovery::Following;
        if matches!(self.providers, Read::Asked(_)) {
            self.providers = Read::Wanted;
        }
        self.resumable()?;
        let (target, open) = (self.reach.target.clone(), self.resume());
        let seated = off_thread(move || miso_client::Client::open_session(&target, &open))
            .await
            .map_err(|error| Failure::Reconnect(error.message))?
            .map_err(|error| Failure::Reconnect(error.to_string()))?;
        let feed = self.feed.upgrade().ok_or(Stop::Quiet)?;
        let (sending, receiving) = seated.client.split();
        read_daemon(receiving, feed).map_err(|error| Failure::Reconnect(error.to_string()))?;
        // Dropping the old outbox closes the old connection.
        self.outbox =
            write_daemon(sending).map_err(|error| Failure::Reconnect(error.to_string()))?;
        // The Daemon may have only dropped the connection, and then the same loop runs on. That
        // cannot be told here, so `LoadedAgain` ends nothing while a reply is open or being sent.
        let Seated {
            snapshot,
            subagents,
            ..
        } = seated;
        self.resnapshot(*snapshot, RootLoop::LoadedAgain)?;
        for child in subagents {
            self.follow.load(child);
        }
        self.send_updates()?;
        self.follow.prompts().unreached(&lost);
        Ok(())
    }

    /// Follows `snapshot` instead, and sends the editor what it lacks.
    fn resnapshot(&mut self, snapshot: Snapshot, root_loop: RootLoop) -> Result<(), Stop> {
        self.follow.resnapshot_of(snapshot, root_loop);
        self.recovery = Recovery::Following;
        self.settle_updates()
    }
}

/// Feeds what the Daemon sends to `feed` from a thread of its own. It ends with the connection,
/// or when the owner is gone.
pub(super) fn read_daemon(
    mut receiving: Receiving,
    feed: mpsc::UnboundedSender<Input>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("miso-acp-reader".into())
        .spawn(move || {
            while let Some(inbound) = receiving.recv() {
                if feed.send(Input::Daemon(inbound)).is_err() {
                    break;
                }
            }
        })
        .map(drop)
}

/// Writes what the owner sends to the Daemon, in order, from a thread of its own. It ends when
/// the owner drops its end or a write fails, and the connection closes with it.
pub(super) fn write_daemon(
    sending: miso_client::Sending,
) -> io::Result<std_mpsc::Sender<ClientMessage>> {
    let (outbox, calls) = std_mpsc::channel::<ClientMessage>();
    thread::Builder::new()
        .name("miso-acp-writer".into())
        .spawn(move || {
            while let Ok(call) = calls.recv() {
                if let Err(error) = sending.send(&call) {
                    tracing::warn!(%error, "could not write to the daemon");
                    break;
                }
            }
        })
        .map(|_| outbox)
}
