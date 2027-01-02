//! The Agent Store's connection to the Agent: the Agent is a Daemon behind a Client, and
//! the store keeps its own copy of the root Session, folded from what the Daemon sends.
//!
//! Every action leaves as a protocol `request` under its Request Id; the reply that comes back
//! is delivered to its `PendingReplies` entry. Session
//! updates fold into the copy: a Snapshot replaces it, committed lines fold one by one and are
//! validated once per batch, a Live Delta streams, a Live Change applies to the live state. A
//! copy that cannot follow (`Lagged`, a line that does not fold) attaches again for a Snapshot,
//! and a root that stopped, or a turnless root with no log that took a change no line carries
//! (`Closed`), is opened and attached again. A dropped or stopped connection is handled in
//! `connection.rs`, and what it brings back in `reconnect.rs`.
//!
//! The store shows only the Pending Restorations it is entitled to: those its own Cancel reply
//! names, those of a file-reference rejection of its own submission, and those that were
//! pending when it attached first (crash recovery, which any Client may take). Another Client's
//! restoration is hidden from `pin_root`, so the restoration step never offers it.
//!
//! The store holds a Window of each Session, never the whole of one (`windows.rs`). A Snapshot
//! lists the root's Subagents, and the store asks for the ones it needs (`subagents.rs`). A
//! child's Session feed arrives as updates for another Session id and folds into a Window of its
//! own (`children.rs`), published beside the root, which the children slice reads.

use super::{AgentState, AgentStore, Copies};
use crate::turn::TurnSummary;
use miso_client::Inbound;
use miso_client::{
    AttachParams, Attached, Catalogs, ClientCall, ClientMessage, FilesParams, GitParams,
    OPENING_TURNS, OpenParams, OpenStart, ReloadParams, RequestParams, RpcError, SandboxStatus,
    ServerError, ServerMessage, ServerResult, Snapshot, TurnRange, TurnsParams, TurnsReply,
    Unfollowable, Update, Window,
};
use miso_core::config::{LoadedConfig, ModelNames};
use miso_core::file_search::FileReference;
use miso_core::git_snapshot::GitSnapshot;
use miso_core::identity::Same;
use miso_core::protocol::{
    Action, AgentError, Outcome, Reply, ReplySender, RequestId, SubmissionId,
};
use miso_core::replica::NeedsAttach;
use miso_core::session_log::SessionUpdate;
use miso_core::types::event::{Rejection, SessionField};
use miso_core::types::{CallSettings, Excerpt, LiveChange, RestoredUserTurn, SessionKind, TurnId};
use miso_core::view_state::EdgeLoad;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

mod asks;
mod children;
/// Where the connection to the Daemon stands, and how it comes back.
mod connection;
mod edges;
mod reads;
mod reconnect;
mod self_update;
pub use connection::{
    ConnectionState, DAEMON_STOPPED, DAEMON_STOPPED_REFUSAL, DAEMON_STOPPED_TAKING, SUBAGENT_GONE,
};
pub use miso_client::{SelfUpdateParams, SelfUpdateStatus, ShownSettings};
pub use reads::Page;
pub use reconnect::{Reached, Reconnected};
pub use self_update::{Heard, SelfUpdate};
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod find;
#[cfg(test)]
mod mcp_tests;
mod subagents;
#[cfg(test)]
mod tests;
mod windows;
pub(crate) use subagents::{Fetch, Subagent};
use windows::{Attaching, Pull, pending_ids, restore_settings};

/// Why a write to the Daemon did not go out.
#[derive(Debug, PartialEq, Eq)]
pub enum Unwritten {
    /// The Daemon cannot be reached: the connection is stopped or lost.
    Unreachable,
    /// Nothing was written and the connection is still up — the message is over the line limit,
    /// say — so no reply can come.
    Refused(String),
    /// The connection dropped while writing: its drop is on the way, and settles the request.
    Dropped,
}

/// Why a request was not written to the Daemon, and so will never be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// The Daemon cannot be reached: the connection is stopped or lost.
    Unreachable,
    /// Nothing was written and the connection is still up: no reply can come. Says why.
    Refused(String),
}

/// What the store needs of the Client: write a call, take what has arrived, and connect again
/// once. Replaced in tests by a fake source of `Inbound` and a sink of what was sent.
pub trait DaemonConnection: Send {
    /// Writes `message`, or says why it did not go out: a message refused before it reached the
    /// connection is not written at all, while a dropped connection is on its way.
    fn send(&self, message: &ClientMessage) -> Result<(), Unwritten>;
    /// What arrived since the last call, without waiting.
    fn drain(&self) -> Vec<Inbound>;
    /// Connects as on startup (starting a Daemon if none is listening), opens `open` and attaches,
    /// which answers the root with its Subagents listed. Once attached, the connection is the new
    /// one from then on. A failure is the end of the Client, unless it relaunches.
    fn reconnect(&self, open: &OpenParams) -> Reconnected;
    /// As `reconnect`, for a Daemon the user stopped: a failure ends nothing, and the Client is
    /// free to try again.
    fn wake(&self, open: &OpenParams) -> Reconnected;
}

/// The Client-visible result of a successful `/reload`: the root's fresh catalogs and the
/// Client's newly read config, applied together by the next frame.
pub struct Reloaded {
    pub catalogs: Catalogs,
    pub config: LoadedConfig,
    /// The models.dev names read with it, for the pickers.
    pub model_names: ModelNames,
}

/// Whether the root is being replaced by a Snapshot the store asked for. Updates that arrive
/// before that Snapshot are older than it, so they are dropped; those that arrive while its turns
/// are on the way go to `assembling`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recovery {
    Following,
    /// `open{Resume}` is out; the `attach` follows its answer.
    Opening(RequestId),
    Attaching(RequestId),
    /// The Snapshot came and the root's turns are on the way (`windows.rs`).
    Assembling,
}

/// Where the file search the Picker asked the Daemon for has got to.
#[derive(Debug, PartialEq)]
enum Files {
    Idle,
    /// `files` is out under this id; an answer to an earlier search is not this one's.
    Asked(RequestId),
    Found(Vec<FileReference>),
}

/// Where the Git Snapshot the Runtime asked the Daemon for has got to. At most one is out: the
/// Runtime's probe schedule asks for the next only after this one is taken.
#[derive(Debug, PartialEq)]
enum Git {
    Idle,
    /// `git` is out under this id.
    Asked(RequestId),
    /// The answer: `None` when the probe failed or timed out, or the call did not get one.
    Answered(Option<GitSnapshot>),
}

/// What became of the latest prompt sent.
#[derive(Clone, Copy)]
enum LastPrompt {
    /// None was sent, or a drop found it answered.
    Settled,
    /// Sent, as this request.
    Asked(RequestId),
    /// A drop lost its reply, and none was sent since.
    InDoubt,
}

pub(super) struct Remote {
    /// The Client's link to the Daemon: what a call is written to and what has arrived.
    daemon: Box<dyn DaemonConnection>,
    /// The open the Client made, for opening the root again.
    open: OpenParams,
    /// The root the store follows.
    root: Uuid,
    /// The Subagents whose feeds are folded in; an ended one's is not, until it starts again.
    following: HashSet<Uuid>,
    /// The Window of each Subagent held.
    windows: HashMap<Uuid, Window>,
    /// What `pin_root` pins of `windows`.
    copies: Copies,
    /// The Subagents the root lists, and where the ask for each one's Session has got to.
    subagents: Arc<Vec<Subagent>>,
    /// The Viewed Agent and the Subagent chosen in the Context tab, which a re-attach asks for.
    viewed: Option<Uuid>,
    chosen: Option<Uuid>,
    /// The root as the Daemon's updates and replies leave it.
    window: Window,
    /// What `pin_root` pins: `window` without the restorations the store is not entitled to.
    published: Excerpt,
    /// The reply senders of the requests sent and not answered.
    replies: HashMap<RequestId, ReplySender>,
    recovery: Recovery,
    /// The `attach` answer, while `recovery` is `Assembling`.
    attaching: Option<Attaching>,
    /// The `turns` calls that are out, by the Session each is about.
    pulls: HashMap<Uuid, Pull>,
    /// The turns asked for at the edges of what is held (`edges.rs`).
    edges: edges::Edges,
    /// The page being read and the jump being loaded (`reads.rs`).
    reads: reads::Reads,
    /// The turns the view has in use, which are not dropped.
    in_use: Vec<(Uuid, TurnId)>,
    /// The time of the frame, which dates the use of turns.
    now: Instant,
    /// The turn at the top of the view, while it is held.
    anchor: Option<TurnId>,
    /// The latest file search.
    files: Files,
    /// The latest git probe.
    git: Git,
    /// The Transcript's search of the Daemon (`find.rs`).
    finding: find::Finding,
    /// The latest request to turn Yolo Mode on: when the Daemon refuses it, the error line says so.
    yolo_asked: Option<RequestId>,
    /// The requests a reconnect or a wake failed, reported once the new root is installed.
    unanswered: Vec<RequestId>,
    /// The restorations this store shows and acknowledges.
    entitled: HashSet<TurnId>,
    /// The restorations the latest committed lines that added any added, which a file-reference
    /// rejection of this store's own submission then claims.
    appeared: Vec<TurnId>,
    /// The Composer submissions this store sent.
    submissions: HashSet<SubmissionId>,
    last_prompt: LastPrompt,
    /// What the last reconnect or wake reached, waiting for the Runtime to take it.
    reached: Option<Reached>,
    /// The Mode and Model shown before a drop or a stop, until the root shows them again.
    shown: ShownSettings,
    /// Where the connection to the Daemon stands.
    connection: ConnectionState,
    /// Why the store refused what the user last asked for, or why a wake or a woken write failed:
    /// the Activity Row shows it where the Daemon's errors show, and nothing else reads it. Cleared
    /// when a Daemon is reached or a request goes out.
    refusal: Option<std::sync::Arc<str>>,
    /// A UI notice received from the Daemon, waiting for the next frame to take it.
    notice: Option<TurnSummary>,
    /// A `/reload` sent and awaiting its answer, with the Client config to apply on success.
    reloading: Option<(RequestId, LoadedConfig, ModelNames)>,
    /// A successful `/reload` result waiting for the next frame to apply it.
    reloaded: Option<Reloaded>,
    /// The root's Sandbox as the latest Snapshot told it, waiting for the next frame.
    sandbox: Option<SandboxStatus>,
    self_update: self_update::SelfUpdates,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("root", &self.root)
            .field("connection", &self.connection)
            .finish_non_exhaustive()
    }
}

impl Remote {
    fn new(daemon: Box<dyn DaemonConnection>, open: OpenParams, attached: Attached) -> Self {
        let Attached { snapshot, turns } = attached;
        let window = Window::new(turns, Instant::now());
        let root = window.id();
        let mut remote = Self {
            daemon,
            open,
            root,
            following: HashSet::new(),
            windows: HashMap::new(),
            copies: Copies::default(),
            subagents: Arc::default(),
            viewed: None,
            chosen: None,
            window: window.clone(),
            published: Excerpt::default(),
            replies: HashMap::new(),
            recovery: Recovery::Following,
            attaching: None,
            pulls: HashMap::new(),
            edges: edges::Edges::default(),
            reads: reads::Reads::default(),
            in_use: Vec::new(),
            now: Instant::now(),
            anchor: None,
            files: Files::Idle,
            git: Git::Idle,
            finding: find::Finding::Idle,
            yolo_asked: None,
            unanswered: Vec::new(),
            entitled: HashSet::new(),
            appeared: Vec::new(),
            submissions: HashSet::new(),
            last_prompt: LastPrompt::Settled,
            reached: None,
            shown: ShownSettings::default(),
            connection: ConnectionState::Connected,
            refusal: None,
            notice: None,
            reloading: None,
            reloaded: None,
            sandbox: None,
            self_update: Default::default(),
        };
        remote.install_root(snapshot, window);
        // review-decision: only restorations pending in the first Snapshot are entitled (crash
        // recovery, first to acknowledge) — one a later Snapshot first reveals (recovery after
        // this Client attached, or this store's own rejected file reference whose lines fell in a
        // re-attach gap) stays hidden here and pending in the Session, because nothing on the
        // wire says whose it is without a Reply change (decisions T26). Reconsider if a Snapshot
        // or Reply gains restoration ownership, or users report restored text that never comes
        // back.
        remote.entitled = pending_ids(&remote.window).collect();
        remote.published = remote.visible();
        remote
    }

    pub(super) fn is_lost(&self) -> bool {
        self.connection.is_lost()
    }

    /// The root the frame pins.
    pub(super) fn published(&self) -> &Excerpt {
        &self.published
    }

    /// The Subagents' Sessions the frame pins with the root.
    pub(super) fn copies(&self) -> &Copies {
        &self.copies
    }

    /// Sends `action` as a protocol request and keeps its reply sender until the answer comes.
    /// Nothing goes out once the Agent is lost, nor while the Daemon is stopped: a submission
    /// wakes it first (`wake_for_submission`). Returns `None` when the request will never be
    /// answered — nothing was written, or the Daemon cannot be reached — so no reply and no
    /// submission is left outstanding. A connection that merely dropped keeps its sender: the
    /// drop is drained next and its reconnect fails the request like any other unanswered one.
    pub(super) fn send(
        &mut self,
        request_id: RequestId,
        session_id: Uuid,
        reply: ReplySender,
        action: Action,
    ) -> Option<Unanswered> {
        if !self.connection.reaches_daemon() {
            return Some(Unanswered::Unreachable);
        }
        self.shown.overridden_by(&action);
        let is_prompt = if let Action::SubmitComposer { submission_id, .. }
        | Action::SubmitPiped { submission_id, .. }
        | Action::SubmitShell { submission_id, .. } = &action
        {
            self.submissions.insert(*submission_id);
            true
        } else {
            false
        };
        if matches!(action, Action::SetYolo(true)) {
            self.yolo_asked = Some(request_id);
        }
        let call = ClientCall::Request(RequestParams { session_id, action });
        match self.write(request_id, call) {
            Ok(()) => self.refusal = None,
            Err(Unwritten::Dropped) => {}
            Err(Unwritten::Unreachable) => return Some(Unanswered::Unreachable),
            Err(Unwritten::Refused(reason)) => return Some(Unanswered::Refused(reason)),
        }
        if is_prompt {
            self.last_prompt = LastPrompt::Asked(request_id);
        }
        self.replies.insert(request_id, reply);
        None
    }

    /// Takes the notice the Daemon left for the UI, if any.
    pub(super) fn take_notice(&mut self) -> Option<TurnSummary> {
        self.notice.take()
    }

    /// Leaves `notice` for the next frame to show.
    pub(super) fn queue_notice(&mut self, notice: TurnSummary) {
        self.notice = Some(notice);
    }

    /// Takes the Sandbox a Snapshot told of since the last call.
    pub(super) fn take_sandbox(&mut self) -> Option<SandboxStatus> {
        self.sandbox.take()
    }

    /// Folds everything that arrived into the copy and republishes it. A stop or a lost
    /// connection ends the batch: what follows in it belonged to the dead connection, an EOF on
    /// the socket included, and nothing more is read from one either.
    pub(super) fn drain(&mut self, now: Instant) {
        self.now = now;
        self.fold_arrived();
        // What was asked for while folding, as the turns an `attach` does not hold, may have been
        // answered already.
        self.fold_arrived();
        self.drop_unused();
    }

    fn fold_arrived(&mut self) {
        if !self.connection.reaches_daemon() {
            return;
        }
        let arrived = self.daemon.drain();
        if arrived.is_empty() {
            return;
        }
        let (held, entitled) = (self.window.clone(), self.entitled.len());
        for inbound in arrived {
            if !self.connection.reaches_daemon() {
                break;
            }
            self.handle(inbound);
        }
        // While a root's turns are on the way the Window still shows the one before it.
        if self.attaching.is_none() {
            self.shown.shown_by(&self.window.excerpt());
        }
        // `visible` builds a new value when it hides a restoration, so a batch that changed
        // nothing keeps what was published (ADR-0012: no-ops publish nothing).
        if self.entitled.len() != entitled || !self.window.same(&held) {
            self.published = self.visible();
        }
    }

    fn handle(&mut self, inbound: Inbound) {
        match inbound {
            Inbound::Message(message) => self.message(message),
            // A line this build cannot read, such as a variant added by a newer Daemon: logged
            // and ignored. When it answers a request it settles that request as refused, so
            // the caller does not wait for an answer that cannot come.
            Inbound::Malformed(fault) => {
                tracing::warn!(%fault, "the daemon sent a line that is not a message");
                if let Some(id) = fault.id {
                    self.refused(id, &fault.error);
                }
            }
            Inbound::Disconnected(error) => {
                tracing::warn!(?error, "lost the daemon; connecting again");
                self.reconnect();
            }
        }
    }

    /// One message of the connection, applied to the copy.
    fn message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Result { id, result } => self.result(id, result),
            ServerMessage::Error {
                id: Some(id),
                error,
            } => self.refused(id, &error),
            ServerMessage::Error { id: None, error } => {
                tracing::warn!(%error, "the daemon refused a line it could not read");
            }
            ServerMessage::SessionUpdate { session_id, update } => {
                if session_id == self.root {
                    self.update(update);
                } else {
                    // Another Session id is a child's feed, if the root announced one.
                    self.child_update(session_id, update);
                }
            }
            // The user asked the Daemon to stop (`miso stop`): stay disconnected, keeping the
            // Session and drafts, until the user next sends something.
            ServerMessage::DaemonStopped => self.stop(),
            ServerMessage::SelfUpdateStatus(status) => self.self_update_told(status),
        }
    }

    fn result(&mut self, id: RequestId, result: ServerResult) {
        match result {
            ServerResult::Reply(reply) => self.reply(id, reply),
            ServerResult::Snapshot(snapshot) if snapshot.session.id() == self.root => {
                self.assemble(snapshot);
            }
            ServerResult::Turns(reply) => self.turns_answered(id, *reply),
            ServerResult::Opened(_) if self.recovery == Recovery::Opening(id) => self.attach(),
            ServerResult::Files(files) if self.files == Files::Asked(id) => {
                self.files = Files::Found(files);
            }
            ServerResult::Git(snapshot) if self.git == Git::Asked(id) => {
                self.git = Git::Answered(snapshot);
            }
            ServerResult::Reloaded(catalogs) => {
                if let Some((asked, config, model_names)) = self.reloading.take()
                    && asked == id
                {
                    self.reloaded = Some(Reloaded {
                        catalogs: *catalogs,
                        config,
                        model_names,
                    });
                    self.notice = Some(TurnSummary::Notice("Reloaded".into()));
                    // Its catalogs are newer than any Snapshot folded before it.
                    self.sandbox = None;
                }
            }
            ServerResult::Opened(_)
            | ServerResult::Snapshot(_)
            | ServerResult::Hello(_)
            | ServerResult::Shutdown
            | ServerResult::Stopping { .. }
            | ServerResult::Files(_)
            | ServerResult::Git(_)
            | ServerResult::Sessions(_) => {}
            ServerResult::Found(found) => {
                self.find_answered(id, Some(found));
            }
            ServerResult::SelfUpdate(status) => self.self_update_answered(id, status),
        }
    }

    /// Delivers `reply` to the request it answers, and learns what it entitles the store to.
    fn reply(&mut self, id: RequestId, reply: Reply) {
        let Some(sender) = self.replies.remove(&id) else {
            return;
        };
        if matches!(reply, Reply::Rejected { .. }) {
            self.yolo_refused(id);
        } else if self.yolo_asked == Some(id) {
            self.yolo_asked = None;
        }
        if let Reply::Accepted {
            outcome: Some(outcome),
            ..
        } = &reply
        {
            match outcome {
                Outcome::Restored { turn_ids } => self.entitled.extend(turn_ids),
                // `/clear` seated this connection on a fresh root: follow it.
                Outcome::NewSession {
                    session_id: Some(new),
                } => {
                    self.root = *new;
                    // What was still to be restored is the last Session's.
                    self.shown = ShownSettings::default();
                    self.attach();
                }
                Outcome::NewSession { session_id: None }
                | Outcome::UserTurn
                | Outcome::Exit
                | Outcome::Providers(_)
                | Outcome::Config(_) => {}
            }
        }
        sender.send(reply);
    }

    /// Shows that Yolo Mode stayed off when `id` was the request to turn it on.
    fn yolo_refused(&mut self, id: RequestId) {
        if self.yolo_asked.take_if(|asked| *asked == id).is_some() {
            self.show_error("yolo is off: the daemon refused it");
        }
    }

    /// The Daemon refused call `id`. A request changed nothing; a refused reopen is the end of
    /// the Session for this Client.
    fn refused(&mut self, id: RequestId, error: &RpcError) {
        if self.turns_refused(id, error) {
            return;
        }
        if self.find_answered(id, None) {
            tracing::warn!(%error, "the daemon refused a find");
            return;
        }
        if self
            .reloading
            .as_ref()
            .is_some_and(|(asked, ..)| *asked == id)
        {
            self.reloading = None;
            self.notice = Some(TurnSummary::Error(format!("could not reload: {error}")));
        } else if self.git == Git::Asked(id) {
            // A refused probe is a failed one: the Status Bar keeps its snapshot.
            tracing::warn!(%error, "the daemon refused a git probe");
            self.git = Git::Answered(None);
        } else if self.files == Files::Asked(id) {
            // The search ends with nothing found, as a scan that finds nothing does.
            tracing::warn!(%error, "the daemon refused a file search");
            self.files = Files::Found(Vec::new());
        } else if self.self_update_refused(id, error) {
        } else if let Some(sender) = self.replies.remove(&id) {
            tracing::warn!(%error, "the daemon refused a request");
            self.yolo_refused(id);
            sender.send(Reply::Rejected {
                reason: Rejection::UnknownSession,
            });
        } else if matches!(self.recovery, Recovery::Opening(open) | Recovery::Attaching(open) if open == id)
        {
            self.lose(&format!("the daemon would not reopen the session: {error}"));
        }
    }

    fn update(&mut self, update: Update) {
        if self.recovery == Recovery::Assembling {
            self.assembling(self.root, update);
            return;
        }
        if self.recovery != Recovery::Following {
            return;
        }
        match SessionUpdate::try_from(update) {
            Ok(update) => {
                if let Err(error) = self.fold(&update) {
                    tracing::warn!(%error, "an update did not fold; attaching again");
                    self.attach();
                } else if let SessionUpdate::Live { change, .. } = &update {
                    self.claim_restorations(change);
                    self.root_announced(change);
                }
                if self.recovery == Recovery::Following {
                    self.pull(self.root);
                }
            }
            Err(Unfollowable::Closed) => self.reopen(),
            Err(Unfollowable::Lagged) => self.attach(),
        }
    }

    /// Opens the root again, then (on the answer) attaches to it.
    fn reopen(&mut self) {
        let id = Uuid::new_v4();
        let open = OpenParams {
            start: OpenStart::Resume { id: self.root },
            ..self.open.clone()
        };
        self.recovery = if self.write(id, ClientCall::Open(open)).is_ok() {
            Recovery::Opening(id)
        } else {
            // The connection dropped: the reconnect that follows brings a Snapshot.
            Recovery::Following
        };
    }

    fn attach(&mut self) {
        let id = Uuid::new_v4();
        let attach = ClientCall::Attach(AttachParams {
            plan_reviews: true,
            session_id: self.root,
        });
        self.recovery = if self.write(id, attach).is_ok() {
            Recovery::Attaching(id)
        } else {
            Recovery::Following
        };
    }

    /// Folds `update` into the root, and notes the restorations committed lines added: a later
    /// batch that added none leaves them, for the `PreparationFailed` that follows.
    fn fold(&mut self, update: &SessionUpdate) -> Result<(), NeedsAttach> {
        let before = self.window.clone();
        let committed = matches!(update, SessionUpdate::Committed(_));
        self.window.apply(update, self.now)?;
        if committed && !self.window.same(&before) {
            let added: Vec<TurnId> = pending_ids(&self.window)
                .filter(|id| !pending_ids(&before).any(|held| held == *id))
                .collect();
            if !added.is_empty() {
                self.appeared = added;
            }
        }
        // Only the settings differ from what was folded: they keep what the Daemon stored.
        restore_settings(&mut self.window);
        Ok(())
    }

    /// A rejected file reference of this store's own submission restores the turn it removed,
    /// which the committed lines just before it added.
    fn claim_restorations(&mut self, change: &LiveChange) {
        if let LiveChange::PreparationFailed {
            submission_id,
            failures,
        } = change
            && !failures.is_empty()
            && self.submissions.contains(submission_id)
        {
            self.entitled.extend(self.appeared.drain(..));
        }
    }

    /// Shows `message` as the Agent's error, until the next Snapshot replaces it.
    fn show_error(&mut self, message: &str) {
        let error = AgentError::Other(message.to_owned());
        self.window.apply_live(&LiveChange::Error(Some(error)));
    }

    /// The connection is gone for good: nothing more is sent or answered.
    fn lose(&mut self, message: &str) {
        self.connection = ConnectionState::Lost;
        // Nothing is re-attaching now: a Subagent viewed later says why it cannot load.
        self.recovery = Recovery::Following;
        self.attaching = None;
        self.abandon_git();
        self.abandon_files();
        self.abandon_find();
        self.abandon_edges("the daemon connection was lost");
        self.abandon_reads("the daemon connection was lost");
        self.abandon_subagents("the daemon connection was lost");
        self.pulls.clear();
        // Dropping the senders settles every pending request as failed.
        self.replies.clear();
        self.show_error(message);
    }
}

impl AgentStore {
    /// A store whose Agent is the Daemon behind `connection`. `open` is the open the Client made
    /// (its directory and environment), and `attached` what the Client's attach answered: the
    /// root's last turns, and the Subagents it lists.
    pub fn remote(
        connection: Box<dyn DaemonConnection>,
        open: OpenParams,
        attached: impl Into<Attached>,
    ) -> Self {
        let remote = Remote::new(connection, open, attached.into());
        let root = Some(remote.published().clone());
        let subagents = Arc::clone(remote.subagents());
        Self {
            state: AgentState {
                root,
                subagents,
                ..AgentState::default()
            },
            remote,
        }
    }

    /// Folds what the Daemon sent since the last frame into the copy: the Runtime calls it once
    /// per frame, before it observes the Agent.
    pub fn drain_inbound(&mut self) {
        self.drain_at(Instant::now());
    }

    /// As `drain_inbound`, at the frame's time `now`: turns not used for the TTL are dropped.
    pub fn drain_at(&mut self, now: Instant) {
        self.remote.drain(now);
        // A stop the Daemon announced hides its Waiting Sessions at once: nothing could answer
        // one, and a prompt with the keys would hold the user out of the Composer until the next
        // frame pinned the root.
        self.state.stopped = self.remote.is_stopped();
    }
}
