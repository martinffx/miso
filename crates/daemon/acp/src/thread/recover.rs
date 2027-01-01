//! Following the Daemon again. After a gap in the root's feed (a lag, a close, an update that does
//! not fold) the thread asks for a Snapshot: `attach`, or `open` and then `attach` when the Daemon
//! closed the root. When the connection drops it connects once more and resumes the same Session.
//! Either way the Snapshot replaces the Replicas and is compared with what the editor was sent.
//!
//! A Session with no turns has no log to resume, so the Daemon cannot bring it back, and it is not
//! opened again under a new id: the thread ends and says to start a new thread.
//!
//! The one exception is a deliberate stop (`miso stop`). The notice of it ends everything the
//! thread was running and leaves it `Stopped`, with no connection and the editor's queue alive. The
//! editor's next prompt wakes it before it is submitted: the thread opens a fresh Session at the
//! Workspace Root it has, which is the Session it already followed when that has a log to load, and
//! follows it from a fresh Snapshot. A Session with no turns is opened as `New`, so the Daemon gives
//! it another id; the editor's id stays what the thread is keyed by and what every notification
//! names.

use std::io;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread;

use tokio::sync::mpsc;

use super::{Input, Owner, Stop, Stopped};
use crate::error::internal;
use crate::threads::off_thread;
use miso_client::{Assembling, Assembly, Client as Daemon, Inbound, Receiving};
use miso_client::{
    AttachParams, ClientCall, ClientMessage, OpenParams, OpenStart, RpcError, ServerMessage,
    ServerResult, Snapshot, TurnsReply, Update,
};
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

/// A Daemon connection, and how to make another, and what this editor connection's threads last
/// heard of the Daemon: that it is stopping.
pub(crate) struct Link {
    pub(crate) client: Daemon,
    pub(crate) reach: Reach,
    pub(crate) stopped: Stopped,
}

/// Whether the root's feed is followed. Updates that arrive while a Snapshot is awaited are older
/// than it, so they are dropped; those that arrive while its turns are (`Assembling`) go to the
/// `Assembly`. Until the root is whole again nothing is judged by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recovery {
    Following,
    /// `open` is out under this id; the `attach` follows its answer.
    Opening(RequestId),
    Attaching(RequestId, RootLoop),
    /// The Snapshot came and the root's turns are on the way (`Owner::assembly`).
    Assembling(RootLoop),
    /// The Daemon said it is stopping (`miso stop`), and the thread waits for the editor's next
    /// prompt with nothing open on the Daemon. The notice ends every running prompt and change of an
    /// option: a new Daemon would not answer them. No call of this thread is outstanding, and an
    /// event of the connection that was closed is not acted on.
    Stopped,
}

impl Owner {
    /// The Daemon said it is stopping (`miso stop`): the thread stays disconnected until the
    /// editor sends its next prompt. Everything the thread was running ends with `reason`, every
    /// request the editor was asked is withdrawn, and no event of this connection is acted on
    /// after its notice.
    pub(super) fn stopped(&mut self, reason: &str) {
        self.recovery = Recovery::Stopped;
        self.stopped.heard();
        // A thread still loading has Subagents on the way that will not come, so the call that
        // opened it fails too: the editor can make it again.
        if let Some(answering) = self.answering.take() {
            let _ = answering(Err(internal(reason)));
        }
        self.fail_running(reason);
        self.requests.withdraw_all();
        self.read_providers_again();
    }

    /// The thread waits for the editor's next prompt, with nothing open on the Daemon.
    pub(super) fn is_stopped(&self) -> bool {
        self.recovery == Recovery::Stopped
    }

    /// The editor sent a prompt while the thread was stopped: connects to the Daemon again and
    /// follows the Session it opens from a fresh Snapshot, so that the prompt is submitted to it
    /// and not to a Daemon that is gone. A Session with no turns has no log to open again, so it is
    /// opened as a new one: the Daemon gives it another id, which the editor is not told of, for the
    /// id it wrote stays the thread's. The thread stays stopped if this fails, so that the next
    /// prompt can try again.
    pub(super) async fn wake(&mut self) -> Result<(), Stop> {
        let open = if self.resumable().is_ok() {
            self.resume()
        } else {
            self.reach.open.clone()
        };
        let snapshot = self.connect_again(open).await?;
        // Nothing waits on the loop that was running: the notice ended every prompt and change of
        // an option it left open, and the Snapshot has started another.
        self.resnapshot(snapshot, RootLoop::LoadedAgain)
    }

    /// Connects to the Daemon at the thread's target and opens `open` on it, which answers with
    /// the Session as the Daemon holds it now. The reader and the writer of the connection are
    /// replaced: dropping the old outbox closes it. A Daemon answered, so whatever this process
    /// last heard of one saying it is stopping is no longer the last word.
    async fn connect_again(&mut self, open: OpenParams) -> Result<Snapshot, Stop> {
        let target = self.reach.target.clone();
        let seated = off_thread(move || miso_client::Client::open_session(&target, &open))
            .await
            .map_err(|error| Failure::Reconnect(error.message))?
            .map_err(|error| Failure::Reconnect(error.to_string()))?;
        self.stopped.ended();
        let feed = self.feed.upgrade().ok_or(Stop::Quiet)?;
        let (sending, receiving) = seated.client.split();
        read_daemon(receiving, feed).map_err(|error| Failure::Reconnect(error.to_string()))?;
        self.outbox =
            write_daemon(sending).map_err(|error| Failure::Reconnect(error.to_string()))?;
        Ok(*seated.snapshot)
    }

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

    /// An update that arrived while the root's turns are on the way.
    pub(super) fn assembling(
        &mut self,
        session_id: uuid::Uuid,
        update: Update,
    ) -> Result<(), Stop> {
        let Some(assembly) = &mut self.assembly else {
            return Ok(());
        };
        match assembly.apply(session_id, update) {
            Ok(()) => Ok(()),
            Err(gap) => self.gap(gap),
        }
    }

    /// The Daemon answered `turns` call `id`, about the root that is being put together or about
    /// a Subagent.
    pub(super) fn turns_answered(&mut self, id: RequestId, reply: TurnsReply) -> Result<(), Stop> {
        let Recovery::Assembling(root_loop) = self.recovery else {
            return self.subagent_answered(id, reply);
        };
        match self.assembly.as_mut().and_then(|a| a.answered(id, reply)) {
            Some(Assembling::Ask(call)) => {
                self.send_call(call.id, call.call);
            }
            Some(Assembling::Done { snapshot, later }) => {
                self.assembly = None;
                self.resnapshot(*snapshot, root_loop)?;
                for (session_id, update) in later {
                    self.session_update(session_id, update)?;
                }
            }
            None => {}
        }
        Ok(())
    }

    /// The Daemon refused call `id`; whether it was a `turns` call, which is then dealt with.
    pub(super) fn turns_refused(&mut self, id: RequestId, error: &RpcError) -> Result<bool, Stop> {
        let Recovery::Assembling(_) = self.recovery else {
            return Ok(self.subagent_refused(id, error));
        };
        let Some(assembly) = self.assembly.as_mut().filter(|a| a.asked() == id) else {
            return Ok(false);
        };
        match assembly.refused(error) {
            Some(call) => {
                self.send_call(call.id, call.call);
                Ok(true)
            }
            None => Err(Failure::Reopen(error.to_string()).into()),
        }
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
                let (assembly, call) = Assembly::new(snapshot);
                self.assembly = Some(assembly);
                // A write that fails is followed by the drop, which reconnects.
                self.recovery = Recovery::Assembling(root_loop);
                self.send_call(call.id, call.call);
                Ok(())
            }
            (_, other) => {
                Err(Failure::Reopen(format!("it answered with {other:?} instead")).into())
            }
        }
    }

    /// Sends the editor what the Sessions it now follows hold for it: the updates, the
    /// acknowledgements, the prompts and the provider read.
    pub(super) fn settle_updates(&mut self) -> Result<(), Stop> {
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
        self.read_providers_again();
        self.resumable()?;
        let open = self.resume();
        let snapshot = self.connect_again(open).await?;
        // The Daemon may have only dropped the connection, and then the same loop runs on. That
        // cannot be told here, so `LoadedAgain` ends nothing while a reply is open or being sent.
        self.resnapshot(snapshot, RootLoop::LoadedAgain)?;
        self.follow.prompts().unreached(&lost);
        Ok(())
    }

    /// Follows `snapshot` instead, asks for the Subagents it lists, and sends the editor what it
    /// lacks.
    fn resnapshot(&mut self, snapshot: Snapshot, root_loop: RootLoop) -> Result<(), Stop> {
        self.follow.resnapshot_of(snapshot, root_loop);
        self.recovery = Recovery::Following;
        self.assembly = None;
        self.load_listed();
        self.settle_updates()
    }
}

/// Feeds what the Daemon sends to `feed` from a thread of its own. It ends with the connection,
/// or when the owner is gone. The notice that the Daemon is stopping is the last thing it
/// forwards: the connection is closing, and what it ended with must not reach the owner as a
/// disconnect after the owner has followed another connection.
pub(super) fn read_daemon(
    mut receiving: Receiving,
    feed: mpsc::UnboundedSender<Input>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("miso-acp-reader".into())
        .spawn(move || {
            while let Some(inbound) = receiving.recv() {
                let stopped = matches!(&inbound, Inbound::Message(ServerMessage::DaemonStopped));
                if feed.send(Input::Daemon(inbound)).is_err() || stopped {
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
