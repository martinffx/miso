//! One ACP thread: a Daemon connection that holds one root Session, and the one task that owns it.
//!
//! The owner task folds what the Daemon sends into a Replica of the root and one per Subagent,
//! compares the root with what the editor was sent and sends the difference, whichever Client
//! caused the change. Everything that changes the thread arrives as an `Input` on one channel: the
//! Daemon's messages now, the editor's calls later. Nothing is shared with the task but its
//! failure, so no lock is held across an await.
//!
//! Blocking Client calls never run on a tokio worker. The read of the Daemon and the open of a
//! Session run on plain OS threads, because a runtime waits for its blocking tasks when it drops:
//! the read ends when the owner lets go of its connection, which the editor hanging up does.
//!
//! Until a lost connection is recovered, a lag, a closed feed, an update that does not fold and a
//! lost Daemon each end the thread. It keeps the reason and answers later calls with it.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;

use agent_client_protocol::v1::schema::{
    NewSessionRequest, NewSessionResponse, SessionId, SessionNotification,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error, ErrorCode};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::sent::Sent;
use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::replica::{NeedsAttach, Replica};
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{LiveChange, RunOutcome, Session};
use crate::client::hello::{Standing, Target};
use crate::client::{self, ConnectError, Inbound, Receiving, Seated};
use crate::identity::Same;
use crate::project::ClientEnv;
use crate::protocol::{
    ChildSnapshot, OpenParams, OpenStart, ServerMessage, Snapshot, Unfollowable, Update,
};

/// Why a thread ended.
#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("the daemon closed this session")]
    Closed,
    #[error("this thread fell behind the daemon's updates")]
    Lagged,
    #[error("lost the connection to the daemon")]
    Lost,
    #[error(transparent)]
    Fold(#[from] NeedsAttach),
}

/// A followed Subagent: its updates fold until the root announces its end.
enum Child {
    Following(Replica),
    Ended(Replica),
}

impl Child {
    fn replica(&self) -> &Replica {
        match self {
            Self::Following(replica) | Self::Ended(replica) => replica,
        }
    }
}

/// The Sessions a thread follows: the root and each Subagent, folded from the Daemon's updates.
/// No IO: what a failure means is the owner's.
pub(super) struct Replicas {
    root_id: Uuid,
    root: Replica,
    children: HashMap<Uuid, Child>,
}

impl Replicas {
    /// The Sessions of a Snapshot, with its Live Changes applied.
    pub(super) fn new(snapshot: Snapshot) -> Self {
        let Snapshot {
            seq,
            session,
            live,
            children,
        } = snapshot;
        let session = live
            .iter()
            .fold(session, |session, change| session.apply_live(change));
        let children = children
            .into_iter()
            .map(|child| {
                let ChildSnapshot {
                    session_id,
                    seq,
                    session,
                    live,
                } = child;
                let session = live
                    .iter()
                    .fold(session, |session, change| session.apply_live(change));
                (session_id, Child::Following(Replica::new(seq, session)))
            })
            .collect();
        Self {
            root_id: session.id(),
            root: Replica::new(seq, session),
            children,
        }
    }

    pub(super) fn root(&self) -> &Session {
        self.root.session()
    }

    /// The copy of Subagent `id`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "read by prompt and subagent updates in later tasks"
        )
    )]
    pub(super) fn child(&self, id: Uuid) -> Option<&Session> {
        self.children
            .get(&id)
            .map(|child| child.replica().session())
    }

    /// Folds an update of Session `id` into its copy. A feed this thread does not follow is
    /// ignored.
    pub(super) fn apply(&mut self, id: Uuid, update: Update) -> Result<(), Failure> {
        if id != self.root_id {
            return self.apply_to_child(id, update);
        }
        let update =
            SessionUpdate::try_from(update).map_err(|unfollowable| match unfollowable {
                Unfollowable::Closed => Failure::Closed,
                Unfollowable::Lagged => Failure::Lagged,
            })?;
        self.root.apply(&update)?;
        if let SessionUpdate::Live { change, .. } = &update {
            self.announced(change);
        }
        Ok(())
    }

    /// The root announced or ended a Subagent.
    fn announced(&mut self, change: &LiveChange) {
        match change {
            // Its lines follow: its `Created` line fills the copy in whole.
            LiveChange::ChildStarted { session_id, .. } => {
                self.children
                    .entry(*session_id)
                    .or_insert_with(|| Child::Following(Replica::new(0, Session::default())));
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
            } => self.end(*session_id, outcome),
            LiveChange::Mode(_)
            | LiveChange::Config(_)
            | LiveChange::Error(_)
            | LiveChange::PreparationFailed { .. }
            | LiveChange::TurnOutput(_) => {}
        }
    }

    /// Settles Subagent `id` with `outcome` and stops following it. One that settled in its own
    /// log keeps its outcome.
    fn end(&mut self, id: Uuid, outcome: &RunOutcome) {
        let Some(Child::Following(replica)) = self.children.get(&id) else {
            return;
        };
        let mut draft = SessionDraft::new(replica.session().clone());
        let ended = match draft.apply_decider(|child| child.settle_delegation(outcome.clone())) {
            Ok(()) => Replica::new(replica.seq(), draft.into_parts().0),
            Err(_) => Replica::new(replica.seq(), replica.session().clone()),
        };
        self.children.insert(id, Child::Ended(ended));
    }

    fn apply_to_child(&mut self, id: Uuid, update: Update) -> Result<(), Failure> {
        let Some(Child::Following(replica)) = self.children.get_mut(&id) else {
            return Ok(());
        };
        // A Subagent's feed ending is told by the root's `ChildEnded`; a lag names the root.
        let Ok(update) = SessionUpdate::try_from(update) else {
            return Ok(());
        };
        // Changes that come before its `Created` line have nothing to change.
        if !matches!(update, SessionUpdate::Committed(_))
            && replica.session().delegation().is_none()
        {
            return Ok(());
        }
        Ok(replica.apply(&update)?)
    }
}

/// What the owner of a thread is told.
enum Input {
    Daemon(Inbound),
}

/// Why the owner stopped.
enum Stop {
    Failed(Failure),
    /// The editor is gone: there is no one to tell.
    Quiet,
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// An open thread, as the editor's calls reach it.
#[derive(Clone)]
pub(super) struct Thread {
    failure: Arc<OnceLock<String>>,
}

impl Thread {
    /// Why the thread ended, once it has.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the editor's calls on a thread land in later tasks"
        )
    )]
    pub(super) fn failure(&self) -> Option<&str> {
        self.failure.get().map(String::as_str)
    }
}

/// The task that owns one thread's state.
struct Owner {
    id: SessionId,
    cx: ConnectionTo<Client>,
    /// Held so the connection closes with the owner, which releases the read of the Daemon.
    _sending: client::Sending,
    inputs: mpsc::UnboundedReceiver<Input>,
    replicas: Replicas,
    sent: Sent,
    failure: Arc<OnceLock<String>>,
}

impl Owner {
    /// Runs the owner on the editor's connection, ending with it.
    fn start(self) -> Result<(), Error> {
        self.cx.clone().spawn(self.run())
    }

    async fn run(mut self) -> Result<(), Error> {
        // An error returned here would close the editor's connection: this thread's end is its own.
        if let Err(Stop::Failed(failure)) = self.follow().await {
            tracing::warn!(%failure, session = %self.id, "ending the thread");
            let _ = self.failure.set(failure.to_string());
        }
        Ok(())
    }

    async fn follow(&mut self) -> Result<(), Stop> {
        self.send_updates()?;
        loop {
            match self.inputs.recv().await {
                Some(Input::Daemon(inbound)) => self.daemon(inbound)?,
                None => return Ok(()),
            }
        }
    }

    fn daemon(&mut self, inbound: Inbound) -> Result<(), Stop> {
        match inbound {
            Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) => {
                let before = self.replicas.root().clone();
                self.replicas.apply(session_id, update)?;
                if !self.replicas.root().same(&before) {
                    self.send_updates()?;
                }
            }
            // Nothing is asked of the Daemon yet, so no answer is due.
            Inbound::Message(message) => tracing::warn!(?message, "an answer nobody waits for"),
            Inbound::Malformed(fault) => {
                tracing::warn!(%fault, "the daemon sent a line that is not a message");
            }
            Inbound::Disconnected(error) => {
                tracing::warn!(?error, "lost the daemon");
                return Err(Failure::Lost.into());
            }
        }
        Ok(())
    }

    /// Sends the editor what it lacks of the root.
    fn send_updates(&mut self) -> Result<(), Stop> {
        for update in self.sent.compare(self.replicas.root(), &HashSet::new()) {
            self.cx
                .send_notification(SessionNotification::new(self.id.clone(), update))
                .map_err(|_| Stop::Quiet)?;
        }
        Ok(())
    }
}

/// The open threads of one editor connection, by ACP session id.
#[derive(Clone)]
pub(super) struct Threads {
    target: Arc<Target>,
    open: Arc<Mutex<HashMap<SessionId, Thread>>>,
}

impl Threads {
    pub(super) fn new(target: Target) -> Self {
        Self {
            target: Arc::new(target),
            open: Arc::default(),
        }
    }

    /// The thread with ACP session id `id`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the editor's calls on a thread land in later tasks"
        )
    )]
    pub(super) fn get(&self, id: &SessionId) -> Option<Thread> {
        self.open().get(id).cloned()
    }

    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Thread>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `session/new`: opens a new Session on a connection of its own, answers with its id, then
    /// starts the thread, so the editor has the id before the first update.
    pub(super) async fn new_session(
        self,
        request: NewSessionRequest,
        responder: Responder<NewSessionResponse>,
        cx: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        let NewSessionRequest {
            cwd, mcp_servers, ..
        } = request;
        if !cwd.is_absolute() {
            return responder.respond_with_error(invalid_params(format!(
                "cwd must be an absolute path: {}",
                cwd.display()
            )));
        }
        if !mcp_servers.is_empty() {
            tracing::warn!(
                count = mcp_servers.len(),
                "ignoring the editor's MCP servers"
            );
        }
        let target = self.target.clone();
        let seated = off_thread(move || open(&target, cwd))
            .await
            .and_then(|seated| seated);
        let owner = match seated.and_then(|seated| seat(cx, seated)) {
            Ok((thread, owner)) => {
                self.open().insert(owner.id.clone(), thread);
                owner
            }
            Err(error) => return responder.respond_with_error(error),
        };
        responder.respond(NewSessionResponse::new(owner.id.clone()))?;
        owner.start()
    }
}

/// Opens a new Session at `cwd` as a plain `miso` launched there would, with this process's
/// environment.
fn open(target: &Target, cwd: PathBuf) -> Result<Seated, Error> {
    let cwd = cwd
        .canonicalize()
        .map_err(|error| invalid_params(format!("cannot use cwd {}: {error}", cwd.display())))?;
    let env = ClientEnv::capture()
        .iter()
        .filter_map(|(name, value)| Some((name.to_str()?.to_owned(), value.to_str()?.to_owned())))
        .collect();
    let open = OpenParams {
        start: OpenStart::New,
        cwd,
        env,
    };
    client::Client::open_session(target, &open)
        .map_err(|error| Error::new(ErrorCode::INTERNAL_ERROR, describe(&error)))
}

/// What the editor is told of a connect that failed. A Daemon that cannot start is mostly one with
/// no credential, and only its log says.
fn describe(error: &ConnectError) -> String {
    const AUTH: &str =
        "if no provider is signed in, run `miso auth openai` or `miso auth openrouter`";
    match error {
        ConnectError::NotStarted { .. } => format!("{error}; {AUTH}"),
        ConnectError::Launch(_) => format!(
            "{error}; {AUTH}; the log is {}",
            crate::config::log_path().display()
        ),
        _ => error.to_string(),
    }
}

/// A thread on `seated`, and the owner that runs it once the editor has its id.
fn seat(cx: ConnectionTo<Client>, seated: Seated) -> Result<(Thread, Owner), Error> {
    let Seated {
        client,
        standing,
        opened,
        snapshot,
    } = seated;
    if let Standing::Other(version) = standing {
        tracing::warn!(%version, "the daemon is from another miso");
    }
    let (sending, receiving) = client.split();
    let (feed, inputs) = mpsc::unbounded_channel();
    read_daemon(receiving, feed).map_err(Error::into_internal_error)?;
    let failure = Arc::new(OnceLock::new());
    let replicas = Replicas::new(*snapshot);
    let owner = Owner {
        id: SessionId::new(replicas.root().id().to_string()),
        cx,
        _sending: sending,
        inputs,
        sent: Sent::new(opened.origin.workspace_root().to_path_buf()),
        replicas,
        failure: failure.clone(),
    };
    let thread = Thread { failure };
    Ok((thread, owner))
}

/// Feeds what the Daemon sends to `feed` from a thread of its own. It ends with the connection,
/// or when the owner is gone.
fn read_daemon(mut receiving: Receiving, feed: mpsc::UnboundedSender<Input>) -> io::Result<()> {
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

/// Runs the blocking `work` on a thread of its own, not a runtime's.
async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error> {
    let (done, result) = oneshot::channel();
    thread::Builder::new()
        .name("miso-acp-open".into())
        .spawn(move || {
            let _ = done.send(work());
        })
        .map_err(Error::into_internal_error)?;
    result
        .await
        .map_err(|_| Error::new(ErrorCode::INTERNAL_ERROR, "opening the session failed"))
}

fn invalid_params(message: String) -> Error {
    Error::new(ErrorCode::INVALID_PARAMS, message)
}
