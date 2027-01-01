//! The Server: serves the Protocol to one Client over any byte stream, one task per stream.
//!
//! A Client says `hello`, `open`s a root through the Session Registry, then sends `request`s. Each
//! `request` goes to the root's command channel with its JSON-RPC id as the Request Id, and the
//! reply is written when the Agent settles it, so a request the Agent is slow to settle does not
//! hold up the requests after it. `open`, `attach`, `turns`, Build Fresh and `/clear` are
//! answered inline: the Server dispatches no further message until each is done. A retry with the same id is answered by the
//! root's own index, so it never acts twice; `/clear` and Build Fresh move a Client and are
//! deduplicated per stream.
//!
//! `attach` starts the Client on a snapshot of its root without its turns, which lists the root's
//! Subagents without their Sessions, and then streams the root's updates and those of the Subagents it follows as
//! `session/update` notifications, in the order each Session produced them. It always answers with
//! a snapshot, because Live Changes are never logged and a Client that missed some could not be
//! brought up to date by lines alone.
//!
//! `turns` answers some turns of the root or of a Subagent, with the Session's state without
//! turns. The last turns of a running Session also start its updates; one the root starts after
//! the `attach` is followed without being asked, and one that has finished is read from its log. A reply about a followed
//! Session goes out after every update it holds and before any later one. It is made to fit in a
//! line: it holds about 1 MiB of turns, and a turn too big for any line is a marker.
//!
//! The Sessions are the root's loop's to read: `attach` and `turns` each ask it.
//!
//! `find` searches the log of the root or of a Subagent on a blocking thread, after a flush. The
//! loop is not asked. The answer is owed like a request's reply, and a new `find` cancels the one
//! before.
//!
//! `files` scans the root's Workspace Root and answers every file it found, unranked: ranking
//! stays in the Client. The answer is owed like a request's reply, so a slow scan holds up nothing.
//!
//! `git` probes the root's Workspace Root and answers the Git Snapshot, or none when the probe
//! timed out. The answer is owed like a request's reply, so a slow probe holds up nothing.
//!
//! `sessions` lists the stored root Sessions of one directory or of every Project. It needs `hello`
//! and no open root, and its answer is owed like `git`'s, so a slow scan holds up nothing.
//!
//! `shutdown` is answered, and then the Daemon is told to stop as a signal stops it
//! (`Server::shutdown_requested`). A deliberate `shutdown` (`miso stop`) answers with how many live
//! roots have work that loading them would continue, and the Daemon then drops its listener and
//! sends every connection the `daemon/stopped` notice on one deadline. A task that has written its
//! notice then parks, holding its seat and its socket open until the process exits: a root must
//! not see its Clients leave, and a Client that asked uses the closing of its connection as the
//! sign that the Daemon has gone.
//!
//! A Server with a Self-Update tells the Client where it stands, in an `update/status`
//! notification after the first `attach` is answered and on each change.
//!
//! A message over the line limit is not sent: an answer is replaced by an error for the same
//! request, and an update by `Lagged` for the root, ending the follow. A Snapshot that is too big
//! ends the follow as well, for the Client never got what the updates would apply to.
//!
//! `/clear` and Build Fresh move only the caller: the root is shared, so resetting it in
//! place would detach every Client. The caller moves to a fresh root instead (US-5a).

use std::collections::{HashMap, VecDeque};
use std::future::{self, Future};
use std::io;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use futures::stream::{FuturesUnordered, StreamExt};
use semver::Version;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use uuid::Uuid;

use self::follow::Follow;
use super::sessions::{Attached, OpenError, SessionRegistry};
use super::update::{SelfUpdate, SelfUpdateState};
use miso_agent::Command;
use miso_agent::{ResolvedSubmission, resolve_submission};
use miso_client::{
    AttachParams, ClientCall, ClientMessage, FindParams, HelloResult, MAX_LINE_BYTES, OpenParams,
    Opened, Reader, ReloadParams, RequestParams, RpcError, SendError, ServerError, ServerMessage,
    ServerResult, SessionsParams, ShutdownParams, TurnRange, TurnsParams, Update, Writer,
};
use miso_core::config::Setting;
use miso_core::file_search::{FileReferenceSearchOptions, discover_file_references};
use miso_core::git_snapshot;
use miso_core::git_snapshot::GitSnapshot;
use miso_core::project::ClientEnv;
use miso_core::protocol::{Action, Builtin, Outcome, Reply, ReplySender, RequestId};

mod attach;
mod find;
mod follow;
mod plan_handoff;
mod read;
mod runtime_switch;
pub(crate) mod shutdown;
mod turns;
mod update;

use shutdown::Shutdown;
pub(crate) use shutdown::{ShutdownKind, StopNotice};

// review-decision: MAX_IN_FLIGHT is a deliberate per-stream bound — at 256 owed replies the Server
// stops reading the stream rather than refusing, so one Client cannot make it hold unbounded
// waiting requests; it sits beside the per-direction line limit deferred to B23, and its test lands
// with that issue. Reconsider when B23 is done or a Client needs more requests in flight.
/// Replies the Server may owe one Client at once. At the limit it stops reading, so a Client cannot make
/// the Server hold an unbounded number of waiting requests.
const MAX_IN_FLIGHT: usize = 256;

/// Serves Clients over the root Sessions of a registry. Clones share the registry and the
/// shutdown a Client may ask for.
#[derive(Clone)]
pub(crate) struct Server {
    registry: SessionRegistry,
    shutdown: Arc<Shutdown>,
    /// The longest line written to a Client.
    max_line: usize,
    /// This build's id, which `hello` answers with.
    version: Version,
    /// None in a Server hosted by `miso -p`, which never updates anything.
    self_update: Option<SelfUpdate>,
}

impl Server {
    pub(crate) fn new(registry: SessionRegistry, version: Version) -> Self {
        Self::with_max_line(registry, MAX_LINE_BYTES, version)
    }

    pub(crate) fn with_max_line(
        registry: SessionRegistry,
        max_line: usize,
        version: Version,
    ) -> Self {
        Self {
            registry,
            shutdown: Arc::default(),
            max_line,
            version,
            self_update: None,
        }
    }

    /// Lets Clients see and steer `self_update`.
    pub(crate) fn with_self_update(mut self, self_update: SelfUpdate) -> Self {
        self.self_update = Some(self_update);
        self
    }

    /// Completes once a Client has asked to shut the Daemon down and its answer is written, with
    /// which stop it asked for. The Daemon then stops as a signal stops it.
    pub(crate) async fn shutdown_requested(&self) -> ShutdownKind {
        self.shutdown.requested().await
    }

    /// Announcing a deliberate stop: drops nothing and answers nothing. The accept loop calls it
    /// after it has dropped the listener, so a Client that wakes on the notice cannot reach the
    /// dying Daemon.
    pub(crate) fn announce_stop(&self) {
        self.shutdown.announce();
    }

    /// Completes once every connection has written its notice of a deliberate stop, or the
    /// deadline for it has passed.
    pub(crate) async fn notices_written(&self) {
        self.shutdown.notices_written().await;
    }

    /// The notice one connection will hold. The accept loop takes it before spawning the task
    /// that serves the connection, so that a stop announced from then on counts it.
    pub(crate) fn notice(&self) -> StopNotice {
        self.shutdown.notice()
    }

    /// Serves one Client until it ends the stream (`Ok`) or the stream fails. A line that is
    /// not a valid message is answered with an error and the stream goes on. Dropping the future,
    /// or the stream ending, gives up the Client's hold on its root; a request sent before the
    /// stream ends still takes effect, and a retry on a new stream gets its reply.
    ///
    /// A deliberate stop ends the connection on the stop branch: the notice is written, which says
    /// that this task has taken it, and then the task parks. It keeps its stream, its seat and its
    /// socket until the process exits: a root must not see its Clients leave, and the Client that
    /// asked uses the closing of its connection as the sign that the Daemon has gone.
    pub(crate) async fn serve<R, W>(&self, reader: R, writer: W) -> io::Result<()>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let notice = self.notice();
        self.serve_with(reader, writer, notice).await
    }

    /// `serve`, holding the notice `notice`, which a caller with no connection yet takes first.
    pub(crate) async fn serve_with<R, W>(
        &self,
        reader: R,
        writer: W,
        mut notice: StopNotice,
    ) -> io::Result<()>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut reader = Reader::<R, ClientMessage>::new(reader);
        let mut writer = Writer::with_max_line(writer, self.max_line);
        let mut serving = Serving::new(
            &self.registry,
            &self.version,
            self.max_line,
            self.self_update.as_ref(),
        );
        // Read ahead during startup to notice EOF, keeping pipelined calls in wire order.
        let mut queued = VecDeque::new();
        'connection: loop {
            let accepting = serving.pending.len() < MAX_IN_FLIGHT;
            let response = tokio::select! {
                biased;
                // First, so a stop takes this connection before a call, a reply owed or an
                // update: the stop is a crash, and nothing is drained first.
                () = notice.stopped() => break,
                Some(status) = update::next_status(&mut serving.status),
                    if serving.status.is_some() => Some(status),
                incoming = async { match queued.pop_front() {
                    Some(next) => Ok(Some(next)),
                    None => reader.next().await,
                } }, if accepting => match incoming? {
                    None => return Ok(()),
                    // A read can outlast the notices' deadline, and it changes nothing: the
                    // stop takes it over.
                    Some(Ok(message)) if matches!(
                        message.call,
                        ClientCall::Attach(_) | ClientCall::Turns(_)
                    ) => {
                        tokio::select! {
                            biased;
                            () = notice.stopped() => break,
                            response = serving.handle(message).boxed() => response,
                        }
                    }
                    Some(Ok(message)) if opens_runtime(&message.call, &serving.stage) => {
                        let available = MAX_IN_FLIGHT - serving.pending.len();
                        let mut open = serving.handle(message).boxed();
                        loop {
                            tokio::select! {
                                biased;
                                () = notice.stopped() => break 'connection,
                                result = &mut open => break result,
                                next = reader.next(), if queued.len() < available => {
                                    let Some(next) = next? else { return Ok(()) };
                                    queued.push_back(next);
                                }
                            }
                        }
                    }
                    Some(Ok(message)) => serving.handle(message).await,
                    Some(Err(fault)) => Some(fault.into()),
                },
                Some(answer) = serving.pending.next(), if !serving.pending.is_empty() => {
                    Some(answer)
                }
                update = next_update(&mut serving.follow), if serving.follow.is_some() => {
                    if update.is_none() {
                        serving.end_follow();
                    }
                    update
                }
            };
            if let Some(response) = response {
                serving.write(&mut writer, response).await?;
            }
            if let Some(kind) = serving.shutdown_asked.take() {
                // The answer is written: the Daemon may go.
                self.shutdown.request(kind);
            }
        }
        // The notice goes out whole or not at all: a half-written line cannot be continued, so a
        // failed write ends the connection here. Dropping the notice says that it is written,
        // which is what the Daemon waits for.
        if let Err(error) = writer.send(&ServerMessage::DaemonStopped).await {
            tracing::debug!(%error, "a Client was not told of the stop");
        }
        drop(notice);
        // The task parks, holding its stream, its seat and its socket until the process exits: a
        // root must not see its Clients leave, and the Client that asked uses the closing of its
        // connection as the sign that the Daemon has gone.
        future::pending::<()>().await;
        Ok(())
    }
}

/// How far a Client has got: `request` needs an open root, and `open` needs `hello`.
enum Stage {
    Fresh,
    Greeted,
    Open(Attached),
}

/// A reply the Server owes the Client, ready once the Agent settles the request.
type Answer = Pin<Box<dyn Future<Output = ServerMessage> + Send>>;

/// What the Server holds for the Client it is serving: how far it has got, what it is owed and
/// what it follows.
struct Serving<'a> {
    registry: &'a SessionRegistry,
    version: &'a Version,
    /// The line limit of this stream, which a `turns` reply is made to fit.
    max_line: usize,
    stage: Stage,
    /// Replies that move this stream between roots. A retry gets the same
    /// destination without moving the Client again.
    answered: HashMap<RequestId, Reply>,
    pending: FuturesUnordered<Answer>,
    /// The root and children the Client attached to, if it has.
    follow: Option<Follow>,
    /// The latest `find`, cancelled when it is replaced or the stream ends.
    finding: Option<find::Running>,
    /// The Client asked for `shutdown` and its answer is not yet written.
    shutdown_asked: Option<ShutdownKind>,
    self_update: Option<&'a SelfUpdate>,
    /// The changes of the Self-Update, followed from the first `attach` on.
    status: Option<watch::Receiver<SelfUpdateState>>,
}

impl<'a> Serving<'a> {
    fn new(
        registry: &'a SessionRegistry,
        version: &'a Version,
        max_line: usize,
        self_update: Option<&'a SelfUpdate>,
    ) -> Self {
        Self {
            registry,
            version,
            max_line,
            self_update,
            status: None,
            stage: Stage::Fresh,
            answered: HashMap::new(),
            pending: FuturesUnordered::new(),
            follow: None,
            finding: None,
            shutdown_asked: None,
        }
    }

    /// Ends the Client's follow. The replies that waited in it are still owed.
    fn end_follow(&mut self) {
        if let Some(mut follow) = self.follow.take() {
            for reply in follow.take_waiting() {
                self.pending.push(Box::pin(future::ready(reply)));
            }
        }
    }

    /// Writes `message`, or what stands in for it when it is over the line limit.
    async fn write<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut Writer<W>,
        message: ServerMessage,
    ) -> io::Result<()> {
        match writer.send(&message).await {
            Ok(()) => return Ok(()),
            Err(SendError::Io(error)) => return Err(error),
            Err(SendError::TooLong) => {}
        }
        match &message {
            // Updates, and the Snapshot that starts them, are only of the open root.
            ServerMessage::SessionUpdate { .. }
            | ServerMessage::Result {
                result: ServerResult::Snapshot(_),
                ..
            } => self.end_follow(),
            _ => {}
        }
        let root = match &self.stage {
            Stage::Open(attached) => Some(attached.session_id()),
            Stage::Fresh | Stage::Greeted => None,
        };
        writer
            .send(&stand_in(message, root))
            .await
            .map_err(io::Error::other)
    }

    /// The response to `message`, or `None` when it is queued in `pending` for later.
    async fn handle(&mut self, ClientMessage { id, call }: ClientMessage) -> Option<ServerMessage> {
        let result = match call {
            ClientCall::Hello(_) => Ok(self.hello()),
            ClientCall::Open(params) => self.open(params).await,
            ClientCall::Request(params) => return self.request(id, params).boxed().await,
            ClientCall::Attach(params) => self.attach(params).await,
            ClientCall::Turns(params) => match self.turns(id, params).await {
                Ok(Some(result)) => Ok(result),
                // The follow sends it.
                Ok(None) => return None,
                Err(error) => Err(error),
            },
            ClientCall::Find(params) => return self.find(id, params),
            ClientCall::Files(params) => return self.files(id, params.session_id),
            ClientCall::Git(params) => return self.git(id, params.session_id),
            ClientCall::Sessions(params) => return self.sessions(id, params),
            ClientCall::Reload(params) => self.reload(params).await,
            ClientCall::Shutdown(params) => self.shutdown(params),
            ClientCall::SelfUpdate(params) => return self.self_update(id, params),
        };
        Some(match result {
            Ok(result) => ServerMessage::ok(id, result),
            Err(error) => ServerMessage::error(Some(id), error),
        })
    }

    /// Answers with this build's versions. It never refuses: what the peer's versions
    /// mean is the Client's to decide.
    fn hello(&mut self) -> ServerResult {
        if matches!(self.stage, Stage::Fresh) {
            self.stage = Stage::Greeted;
        }
        ServerResult::Hello(HelloResult::ours(self.version.clone()))
    }

    /// Answers, and has `serve` tell the Daemon to stop once the answer is written. Running turns
    /// are recovered on the next open, as after any stop.
    ///
    /// A deliberate stop answers with how many live roots have work that loading them would carry
    /// on, counted now, as the answer is made.
    fn shutdown(&mut self, params: ShutdownParams) -> Result<ServerResult, RpcError> {
        if matches!(self.stage, Stage::Fresh) {
            return Err(hello_first());
        }
        let (kind, result) = if params.deliberate {
            let unfinished = self.registry.unfinished_sessions();
            (
                ShutdownKind::Deliberate,
                ServerResult::Stopping { unfinished },
            )
        } else {
            (ShutdownKind::Restart, ServerResult::Shutdown)
        };
        self.shutdown_asked = Some(kind);
        Ok(result)
    }

    /// Opens a root and holds it for this Client. A second `open` moves the Client to the
    /// new root and gives up the old one.
    async fn open(&mut self, params: OpenParams) -> Result<ServerResult, RpcError> {
        if matches!(self.stage, Stage::Fresh) {
            return Err(hello_first());
        }
        let env = ClientEnv::from_vars(params.env);
        match self.registry.open(params.start, params.cwd, env).await {
            Ok(attached) => {
                let opened = Opened {
                    session_id: attached.session_id(),
                    origin: attached.context().origin.clone(),
                    catalogs: Box::new(attached.catalogs()),
                };
                self.stage = Stage::Open(attached);
                // What the Client followed on its last root is not this one's.
                self.end_follow();
                Ok(ServerResult::Opened(opened))
            }
            Err(error) => {
                tracing::warn!(%error, "a Client could not open a Session");
                Err(rpc_error(error))
            }
        }
    }

    /// Re-reads config, Modes, project inputs and per-root resources for every live root and
    /// answers the open root's fresh catalogs. No live root or invalid config is an error, and
    /// the old config keeps running.
    async fn reload(&mut self, _params: ReloadParams) -> Result<ServerResult, RpcError> {
        let attached = match &self.stage {
            Stage::Open(attached) => attached,
            Stage::Fresh => return Err(hello_first()),
            Stage::Greeted => return Err(RpcError::Server(ServerError::NotLive)),
        };
        self.registry
            .reload()
            .await
            .map_err(|message| RpcError::Server(ServerError::Io { message }))?;
        Ok(ServerResult::Reloaded(Box::new(attached.catalogs())))
    }

    /// Starts following the open root, in place of any follow the Client had. The response is
    /// written before the follow's first message.
    async fn attach(&mut self, params: AttachParams) -> Result<ServerResult, RpcError> {
        match &self.stage {
            Stage::Open(attached) if attached.session_id() == params.session_id => {}
            Stage::Fresh => return Err(hello_first()),
            Stage::Greeted | Stage::Open(_) => return Err(RpcError::Server(ServerError::NotLive)),
        }
        // A failed attach leaves the Client with no follow, not a stale one.
        self.end_follow();
        let Stage::Open(attached) = &self.stage else {
            return Err(RpcError::Server(ServerError::NotLive));
        };
        let (result, mut follow) = attach::attach(attached).await?;
        if params.plan_reviews {
            let seat = std::sync::Arc::new(());
            let _ = attached.send(Command::PlanReviews(std::sync::Arc::downgrade(&seat)));
            follow.plan_reviews = Some(seat);
        }
        self.follow = Some(follow);
        self.follow_status();
        Ok(result)
    }

    /// Answers `turns` about the open root or one of its Subagents, which the root's loop reads.
    /// `None` when the follow sends the reply, so that it falls in place among the updates. The
    /// last turns need a follow to start updates on.
    async fn turns(
        &mut self,
        id: RequestId,
        params: TurnsParams,
    ) -> Result<Option<ServerResult>, RpcError> {
        let attached = match &self.stage {
            Stage::Open(attached) => attached,
            Stage::Fresh => return Err(hello_first()),
            Stage::Greeted => return Err(RpcError::Server(ServerError::NotLive)),
        };
        let follow = self.follow.as_mut().filter(|follow| !follow.stopped());
        if follow.is_none() && matches!(params.range, TurnRange::Last { .. }) {
            return Err(RpcError::Server(ServerError::NotLive));
        }
        let read = read::ask(&attached.commands(), params.session_id).await?;
        let root = attached.session_id();
        turns::answer(follow, root, id, params, read, self.max_line)
    }

    /// Queues the search of the open root's Session, or of a Subagent's; its answer is written
    /// when it is done. It cancels the search before it.
    fn find(&mut self, id: RequestId, params: FindParams) -> Option<ServerMessage> {
        let attached = match &self.stage {
            Stage::Open(attached) => attached,
            Stage::Fresh => return Some(ServerMessage::error(Some(id), hello_first())),
            Stage::Greeted => return Some(not_live(id)),
        };
        let (running, search) = find::search(attached, params);
        self.finding = Some(running);
        self.pending.push(Box::pin(async move {
            match search.await {
                Ok(found) => ServerMessage::ok(id, ServerResult::Found(found)),
                Err(error) => ServerMessage::error(Some(id), error),
            }
        }));
        None
    }

    /// The Workspace Root `files` and `git` read: the open root's, not the Client's directory,
    /// and how long they let a `git` call run there (`None`: no git).
    fn workspace_root(&self, session_id: Uuid) -> Result<(PathBuf, Option<Duration>), RpcError> {
        match &self.stage {
            Stage::Open(attached) if attached.session_id() == session_id => Ok((
                attached.context().origin.workspace_root().to_path_buf(),
                attached.git_timeout(),
            )),
            Stage::Fresh => Err(hello_first()),
            Stage::Greeted | Stage::Open(_) => Err(RpcError::Server(ServerError::NotLive)),
        }
    }

    /// Queues the scan of the open root's Workspace Root for every file, unranked: the Client
    /// ranks them. The answer is written when it is done.
    fn files(&mut self, id: RequestId, session_id: Uuid) -> Option<ServerMessage> {
        let (root, git_timeout) = match self.workspace_root(session_id) {
            Ok(found) => found,
            Err(error) => return Some(ServerMessage::error(Some(id), error)),
        };
        self.pending.push(Box::pin(async move {
            let scan = tokio::task::spawn_blocking(move || {
                discover_file_references(&root, FileReferenceSearchOptions::default(), git_timeout)
            });
            match scan.await {
                Ok(files) => ServerMessage::ok(id, ServerResult::Files(files)),
                Err(error) => ServerMessage::error(Some(id), scan_failed("the file scan", &error)),
            }
        }));
        None
    }

    /// Queues the probe of the open root's Workspace Root; its answer is written when it is done.
    fn git(&mut self, id: RequestId, session_id: Uuid) -> Option<ServerMessage> {
        let (root, timeout) = match self.workspace_root(session_id) {
            Ok(found) => found,
            Err(error) => return Some(ServerMessage::error(Some(id), error)),
        };
        // No git status where Miso may not run git: the answer of a non-git root. `None` would
        // tell the Client to keep the branch it last saw, which may be another root's.
        let Some(timeout) = timeout else {
            let no_branch = Some(GitSnapshot::NoBranch);
            return Some(ServerMessage::ok(id, ServerResult::Git(no_branch)));
        };
        self.pending.push(Box::pin(async move {
            match tokio::task::spawn_blocking(move || git_snapshot::probe(&root, timeout)).await {
                Ok(snapshot) => ServerMessage::ok(id, ServerResult::Git(snapshot)),
                Err(error) => ServerMessage::error(Some(id), scan_failed("the git probe", &error)),
            }
        }));
        None
    }

    /// Queues the listing of the stored Sessions; its answer is written when the scan is done.
    /// Dropping the stream drops it, and the scan on its blocking task ends unheard.
    fn sessions(&mut self, id: RequestId, params: SessionsParams) -> Option<ServerMessage> {
        if matches!(self.stage, Stage::Fresh) {
            return Some(ServerMessage::error(Some(id), hello_first()));
        }
        let registry = self.registry.clone();
        self.pending.push(Box::pin(async move {
            match registry.list(params.cwd).await {
                Ok(sessions) => ServerMessage::ok(id, ServerResult::Sessions(sessions)),
                Err(error) => {
                    tracing::warn!(%error, "a Client could not list the Sessions");
                    ServerMessage::error(Some(id), rpc_error(error))
                }
            }
        }));
        None
    }

    /// Routes a request to the root with `id` as its Request Id. A request naming a Session the
    /// root does not own is the loop's to refuse, so the Server does not check `session_id`.
    async fn request(
        &mut self,
        id: RequestId,
        RequestParams { session_id, action }: RequestParams,
    ) -> Option<ServerMessage> {
        let attached = match &mut self.stage {
            Stage::Open(attached) => attached,
            Stage::Fresh => return Some(ServerMessage::error(Some(id), hello_first())),
            Stage::Greeted => return Some(not_live(id)),
        };
        if let Some(reply) = self.answered.get(&id) {
            return Some(reply_message(id, reply.clone()));
        }
        if matches!(action, Action::PlanDecision { .. })
            && (session_id != attached.session_id()
                || self
                    .follow
                    .as_ref()
                    .and_then(|f| f.plan_reviews.as_ref())
                    .is_none())
        {
            return Some(not_live(id));
        }
        if let Action::PlanDecision {
            session_id: original,
            review_id,
            decision:
                miso_core::types::PlanDecision::Approve {
                    context: miso_core::types::BuildContext::Clear,
                    note,
                },
        } = &action
        {
            if *original != session_id {
                return Some(not_live(id));
            }
            let reply = plan_handoff::build(attached, id, *review_id, note.clone()).await;
            if matches!(
                reply,
                Reply::Accepted {
                    outcome: Some(Outcome::NewSession { .. }),
                    ..
                }
            ) {
                self.end_follow();
            }
            self.answered.insert(id, reply.clone());
            return Some(reply_message(id, reply));
        }
        // The Daemon's own setting: no Session has a say in it, whatever it runs on or is busy with.
        if let Action::SetSetting(Setting::SelfUpdate(update)) = action {
            let registry = self.registry.clone();
            self.pending.push(Box::pin(async move {
                let reply = match registry.save_self_update(update).await {
                    Ok(()) => Reply::Accepted {
                        seqs: RangeInclusive::new(1, 0),
                        outcome: None,
                    },
                    Err(message) => Reply::Failed { message },
                };
                reply_message(id, reply)
            }));
            return None;
        }
        if session_id == attached.session_id()
            && let Some(reply) = runtime_switch::select(attached, id, &action).await
        {
            if matches!(
                reply,
                Reply::Accepted {
                    outcome: Some(Outcome::NewSession { .. }),
                    ..
                }
            ) {
                self.follow = None;
            }
            self.answered.insert(id, reply.clone());
            return Some(reply_message(id, reply));
        }
        if session_id == attached.session_id() && is_clear(&action, attached) {
            let reply = start_new(attached).await;
            if matches!(reply, Reply::Accepted { .. }) {
                // The Client has left the old root: its feed is not the Client's any more.
                self.end_follow();
            }
            self.answered.insert(id, reply.clone());
            return Some(reply_message(id, reply));
        }
        let (reply, settled) = ReplySender::channel();
        let command = Command::Request {
            request_id: id,
            session_id,
            reply,
            action,
        };
        if attached.send(command).is_err() {
            return Some(not_live(id));
        }
        self.pending.push(Box::pin(async move {
            // The sender is dropped unanswered only when the root's loop ended.
            match settled.await {
                Ok(reply) => reply_message(id, reply),
                Err(_) => not_live(id),
            }
        }));
        None
    }
}

/// What is sent instead of `message`, which is over the line limit. An update becomes `Lagged`
/// for `root`, whichever Session it was about, because Clients attach again only for the root.
fn stand_in(message: ServerMessage, root: Option<Uuid>) -> ServerMessage {
    let too_long = || {
        RpcError::Server(ServerError::Io {
            message: "the answer is over the line limit".into(),
        })
    };
    match message {
        ServerMessage::Result { id, .. } => {
            tracing::warn!(%id, "an answer is over the line limit");
            ServerMessage::error(Some(id), too_long())
        }
        ServerMessage::Error { id, .. } => {
            tracing::warn!(?id, "an error is over the line limit");
            ServerMessage::error(id, too_long())
        }
        ServerMessage::SessionUpdate { session_id, .. } => {
            tracing::warn!(%session_id, "an update is over the line limit");
            ServerMessage::SessionUpdate {
                session_id: root.unwrap_or(session_id),
                update: Update::Lagged,
            }
        }
        // Neither can be over the limit: a notice has an empty params, and a status is a version
        // and a short reason.
        message @ (ServerMessage::DaemonStopped | ServerMessage::SelfUpdateStatus(_)) => message,
    }
}

/// What the Server refuses with for an `OpenError`.
fn rpc_error(error: OpenError) -> RpcError {
    let message = error.to_string();
    RpcError::Server(match error {
        OpenError::NotFound(_) => ServerError::NotFound { message },
        OpenError::Corrupt(_) => ServerError::Corrupt { message },
        OpenError::Io(_) => ServerError::Io { message },
    })
}

/// A blocking task of the Server's that panicked or was cancelled.
fn scan_failed(what: &str, error: &tokio::task::JoinError) -> RpcError {
    RpcError::Server(ServerError::Io {
        message: format!("{what} failed: {error}"),
    })
}

/// The next message of the Client's follow, or `None` when there is nothing more to follow.
async fn next_update(follow: &mut Option<Follow>) -> Option<ServerMessage> {
    follow.as_mut()?.next().await
}

/// Calls that can block on a new CLI handshake. Abandon them on disconnect.
fn opens_runtime(call: &ClientCall, stage: &Stage) -> bool {
    match call {
        ClientCall::Open(_) => true,
        ClientCall::Request(RequestParams { action, .. }) => {
            matches!(
                action,
                Action::SetModel(_) | Action::SetSetting(Setting::Model(_))
            ) || matches!(stage, Stage::Open(attached) if is_clear(action, attached))
        }
        _ => false,
    }
}

/// Whether `action` is a Composer submission the loop would resolve to `/clear`, classified by
/// the loop's own resolver so the two never disagree.
fn is_clear(action: &Action, attached: &Attached) -> bool {
    let Action::SubmitComposer { text, .. } = action else {
        return false;
    };
    matches!(
        resolve_submission(text, &attached.context().skills),
        Ok(ResolvedSubmission::Builtin(Builtin::NewSession))
    )
}

/// Moving a Client to another root carries no sequences for the destination.
fn moved(attached: &Attached) -> Reply {
    Reply::Accepted {
        seqs: RangeInclusive::new(1, 0),
        outcome: Some(Outcome::NewSession {
            session_id: Some(attached.session_id()),
        }),
    }
}

async fn start_new(attached: &mut Attached) -> Reply {
    match attached.start_new().await {
        Ok(()) => moved(attached),
        Err(error) => Reply::Failed {
            message: error.to_string(),
        },
    }
}

fn reply_message(id: RequestId, reply: Reply) -> ServerMessage {
    ServerMessage::ok(id, ServerResult::Reply(reply))
}

fn not_live(id: RequestId) -> ServerMessage {
    ServerMessage::error(Some(id), RpcError::Server(ServerError::NotLive))
}

fn hello_first() -> RpcError {
    RpcError::InvalidRequest("hello must come first".into())
}

#[cfg(test)]
mod tests;
