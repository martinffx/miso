//! The Agent Store's connection to the Agent: the Agent is a Daemon behind a Client, and
//! the store keeps its own copy of the root Session, folded from what the Daemon sends.
//!
//! Every action leaves as a protocol `request` under its Request Id; the reply that comes back
//! is delivered to its `PendingReplies` entry. Session
//! updates fold into the copy: a Snapshot replaces it, committed lines fold one by one and are
//! validated once per batch, a Live Delta streams, a Live Change applies to the live state. A
//! copy that cannot follow (`Lagged`, a line that does not fold) attaches again for a Snapshot,
//! and a root that stopped, or a turnless root with no log that took a change no line carries
//! (`Closed`), is opened and attached again. When the connection drops the
//! store connects again once and takes the Snapshot it answers; the requests that were waiting
//! are failed, not sent again, and when it cannot connect the store is lost.
//!
//! The store shows only the Pending Restorations it is entitled to: those its own Cancel reply
//! names, those of a file-reference rejection of its own submission, and those that were
//! pending when it attached first (crash recovery, which any Client may take). Another Client's
//! restoration is hidden from `pin_root`, so the restoration step never offers it.
//!
//! A child's Session feed arrives as updates for another Session id and folds into a copy of its
//! own (`children.rs`), listed in the root copy's live state, so the
//! children slice, the Agent Rows and the Transcript read it.

use super::{AgentState, AgentStore};
use crate::turn::TurnSummary;
use miso_client::Inbound;
use miso_client::{
    AttachParams, Attached, Catalogs, ClientCall, ClientMessage, FilesParams, GitParams,
    ListedSubagent, OpenParams, OpenStart, ReloadParams, RequestParams, RpcError, SandboxStatus,
    ServerMessage, ServerResult, ShutdownParams, Snapshot, SubagentParams, Unfollowable, Update,
};
use miso_core::config::{LoadedConfig, ModelNames};
use miso_core::file_search::FileReference;
use miso_core::git_snapshot::GitSnapshot;
use miso_core::identity::Same;
use miso_core::protocol::{
    Action, AgentError, Outcome, Reply, ReplySender, RequestId, SubmissionId,
};
use miso_core::replica::{NeedsAttach, Replica};
use miso_core::session_log::SessionUpdate;
use miso_core::session_log::stored_model;
use miso_core::types::event::{Rejection, SessionDraft, SessionEvent, SessionField};
use miso_core::types::{CallSettings, LiveChange, RestoredUserTurn, Session, TurnId};
use std::collections::{HashMap, HashSet};
use std::io;
use uuid::Uuid;

mod children;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
#[cfg(test)]
mod mcp_tests;
#[cfg(test)]
mod tests;

/// What the store needs of the Client: write a call, take what has arrived, and connect again
/// once. Replaced in tests by a fake source of `Inbound` and a sink of what was sent.
pub trait DaemonConnection: Send {
    /// Sends `message`; fails once the connection has dropped.
    fn send(&self, message: &ClientMessage) -> io::Result<()>;
    /// What arrived since the last call, without waiting.
    fn drain(&self) -> Vec<Inbound>;
    /// Connects as on startup (starting a Daemon if none is listening), opens `open` and attaches,
    /// answering the root and each Subagent it lists, with the Daemon's build version. The
    /// connection is the new one from then on.
    fn reconnect(&self, open: &OpenParams) -> io::Result<(Attached, Option<semver::Version>)>;
}

/// The Client-visible result of a successful `/reload`: the root's fresh catalogs and the
/// Client's newly read config, applied together by the next frame.
pub struct Reloaded {
    pub catalogs: Catalogs,
    pub config: LoadedConfig,
    /// The models.dev names read with it, for the pickers.
    pub model_names: ModelNames,
}

/// Whether the copy is being replaced by a Snapshot the store asked for. Updates that arrive
/// meanwhile are older than that Snapshot, so they are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recovery {
    Following,
    /// `open{Resume}` is out; the `attach` follows its answer.
    Opening(RequestId),
    Attaching(RequestId),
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

pub(super) struct Remote {
    connection: Box<dyn DaemonConnection>,
    /// The open the Client made, for opening the root again.
    open: OpenParams,
    /// The root the store follows.
    root: Uuid,
    /// The children followed, each with the last log line folded into its copy.
    children: children::Followed,
    /// The Subagents the root's latest Snapshot listed: each one's name and state, without its
    /// Session. A listed Subagent is asked for with `subagent`, and its Session replaces the copy
    /// the store held.
    listed: Vec<ListedSubagent>,
    /// The `subagent` calls the store sent and not answered, by the Subagent each names.
    asking: HashMap<RequestId, Uuid>,
    /// The root as the Daemon's updates leave it, with the children's copies in its live state,
    /// and the last log line folded into it.
    replica: Replica,
    /// What `pin_root` pins: `session` without the restorations the store is not entitled to.
    published: Session,
    /// The reply senders of the requests sent and not answered.
    replies: HashMap<RequestId, ReplySender>,
    recovery: Recovery,
    /// The latest file search.
    files: Files,
    /// The latest git probe.
    git: Git,
    /// The latest request to turn Yolo Mode on: when the Daemon refuses it, the error line says so.
    yolo_asked: Option<RequestId>,
    /// The restorations this store shows and acknowledges.
    entitled: HashSet<TurnId>,
    /// The restorations the latest committed lines that added any added, which a file-reference
    /// rejection of this store's own submission then claims.
    appeared: Vec<TurnId>,
    /// The Composer submissions this store sent.
    submissions: HashSet<SubmissionId>,
    /// The connection dropped and connecting again failed.
    lost: bool,
    /// `/restart` asked the Daemon to stop: the next successful reconnect reports the build it
    /// came back on.
    restarting: bool,
    /// A UI notice received from the Daemon, waiting for the next frame to take it.
    notice: Option<TurnSummary>,
    /// A `/reload` sent and awaiting its answer, with the Client config to apply on success.
    reloading: Option<(RequestId, LoadedConfig, ModelNames)>,
    /// A successful `/reload` result waiting for the next frame to apply it.
    reloaded: Option<Reloaded>,
    /// The root's Sandbox as the latest Snapshot told it, waiting for the next frame.
    sandbox: Option<SandboxStatus>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("root", &self.root)
            .field("lost", &self.lost)
            .finish_non_exhaustive()
    }
}

impl Remote {
    fn new(connection: Box<dyn DaemonConnection>, open: OpenParams, attached: Attached) -> Self {
        let root = attached.snapshot.session.id();
        let mut remote = Self {
            connection,
            open,
            root,
            children: children::Followed::new(),
            listed: Vec::new(),
            asking: HashMap::new(),
            replica: Replica::new(0, Session::default()),
            published: Session::default(),
            replies: HashMap::new(),
            recovery: Recovery::Following,
            files: Files::Idle,
            git: Git::Idle,
            yolo_asked: None,
            entitled: HashSet::new(),
            appeared: Vec::new(),
            submissions: HashSet::new(),
            lost: false,
            restarting: false,
            notice: None,
            reloading: None,
            reloaded: None,
            sandbox: None,
        };
        remote.fold_attached(attached);
        // review-decision: only restorations pending in the first Snapshot are entitled (crash
        // recovery, first to acknowledge) — one a later Snapshot first reveals (recovery after
        // this Client attached, or this store's own rejected file reference whose lines fell in a
        // re-attach gap) stays hidden here and pending in the Session, because nothing on the
        // wire says whose it is without a Reply change (decisions T26). Reconsider if a Snapshot
        // or Reply gains restoration ownership, or users report restored text that never comes
        // back.
        remote.entitled = pending_ids(remote.session()).collect();
        remote.published = remote.visible();
        remote
    }

    /// The root as the Daemon's updates leave it.
    fn session(&self) -> &Session {
        self.replica.session()
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost
    }

    /// The root the frame pins.
    pub(super) fn published(&self) -> &Session {
        &self.published
    }

    /// Sends `action` as a protocol request and keeps its reply sender until the answer comes.
    pub(super) fn send(
        &mut self,
        request_id: RequestId,
        session_id: Uuid,
        reply: ReplySender,
        action: Action,
    ) -> bool {
        if self.lost {
            return false;
        }
        if let Action::SubmitComposer { submission_id, .. }
        | Action::SubmitPiped { submission_id, .. }
        | Action::SubmitShell { submission_id, .. } = &action
        {
            self.submissions.insert(*submission_id);
        }
        if matches!(action, Action::SetYolo(true)) {
            self.yolo_asked = Some(request_id);
        }
        let call = ClientCall::Request(RequestParams { session_id, action });
        // A write that fails keeps its sender: the drop is drained next and its reconnect fails
        // this request like any other unanswered one.
        let _ = self.send_call(request_id, call);
        self.replies.insert(request_id, reply);
        true
    }

    /// Asks the Daemon for the files of the root, in place of any search before it. The Daemon
    /// sends every file and the Picker ranks them.
    pub(super) fn search_files(&mut self) {
        let id = Uuid::new_v4();
        let call = ClientCall::Files(FilesParams {
            session_id: self.root,
        });
        self.files = if self.send_call(id, call) {
            Files::Asked(id)
        } else {
            Files::Found(Vec::new())
        };
    }

    /// The files of the latest search, once the Daemon has answered.
    pub(super) fn take_files(&mut self) -> Option<Vec<FileReference>> {
        match std::mem::replace(&mut self.files, Files::Idle) {
            Files::Found(files) => Some(files),
            other => {
                self.files = other;
                None
            }
        }
    }

    /// Asks the Daemon for the Git Snapshot of the root's Workspace Root. A call that cannot be
    /// sent is answered as a failed probe, so the Runtime's schedule never waits on it.
    pub(super) fn probe_git(&mut self) {
        let id = Uuid::new_v4();
        let call = ClientCall::Git(GitParams {
            session_id: self.root,
        });
        self.git = if self.send_call(id, call) {
            Git::Asked(id)
        } else {
            Git::Answered(None)
        };
    }

    /// The answer to the latest probe, once the Daemon has given it.
    pub(super) fn take_git(&mut self) -> Option<Option<GitSnapshot>> {
        match std::mem::replace(&mut self.git, Git::Idle) {
            Git::Answered(snapshot) => Some(snapshot),
            other => {
                self.git = other;
                None
            }
        }
    }

    /// A probe in flight when the connection drops gets no answer: it ends as a
    /// failed one.
    fn abandon_git(&mut self) {
        if matches!(self.git, Git::Asked(_)) {
            self.git = Git::Answered(None);
        }
    }

    /// A search in flight when the connection drops gets no answer: it ends as one
    /// that found nothing.
    fn abandon_files(&mut self) {
        if matches!(self.files, Files::Asked(_)) {
            self.files = Files::Found(Vec::new());
        }
    }

    /// Asks the Daemon to shut down. Its answer needs no one: the connection then drops, and the
    /// reconnect that follows starts the next Daemon. Returns whether the request was sent.
    pub(super) fn shutdown(&mut self) -> bool {
        let call = ClientCall::Shutdown(ShutdownParams {});
        let sent = self.send_call(Uuid::new_v4(), call);
        if sent {
            self.restarting = true;
        } else {
            tracing::warn!("could not ask the daemon to shut down");
        }
        sent
    }

    /// Takes the notice the Daemon left for the UI, if any.
    pub(super) fn take_notice(&mut self) -> Option<TurnSummary> {
        self.notice.take()
    }

    /// Leaves `notice` for the next frame to show.
    pub(super) fn queue_notice(&mut self, notice: TurnSummary) {
        self.notice = Some(notice);
    }

    /// Sends `/reload` with the Client config to apply once the Daemon answers successfully.
    pub(super) fn reload(&mut self, config: LoadedConfig, model_names: ModelNames) -> bool {
        if self.lost || self.reloading.is_some() {
            self.notice = Some(TurnSummary::Error(
                "could not reload: the daemon is not reachable".into(),
            ));
            return false;
        }
        let id = Uuid::new_v4();
        let call = ClientCall::Reload(ReloadParams {
            session_id: self.root,
        });
        if self.send_call(id, call) {
            self.reloading = Some((id, config, model_names));
            true
        } else {
            self.notice = Some(TurnSummary::Error(
                "could not ask the daemon to reload".into(),
            ));
            false
        }
    }

    /// Takes a successful `/reload` result waiting for the UI to apply.
    pub(super) fn take_reloaded(&mut self) -> Option<Reloaded> {
        self.reloaded.take()
    }

    /// Takes the Sandbox a Snapshot told of since the last call.
    pub(super) fn take_sandbox(&mut self) -> Option<SandboxStatus> {
        self.sandbox.take()
    }

    fn send_call(&self, id: RequestId, call: ClientCall) -> bool {
        self.connection.send(&ClientMessage { id, call }).is_ok()
    }

    /// Folds everything that arrived into the copy and republishes it. An attach reply sends the
    /// `subagent` calls as it is folded, so what arrived meanwhile is read once more: never until
    /// the Daemon is quiet, which would hold the frame.
    pub(super) fn drain(&mut self) {
        for _ in 0..2 {
            let arrived = self.connection.drain();
            if arrived.is_empty() {
                return;
            }
            let (copy, entitled) = (self.session().clone(), self.entitled.len());
            for inbound in arrived {
                self.handle(inbound);
            }
            // `visible` builds a new Session when it hides a restoration, so a batch that changed
            // nothing keeps what was published (ADR-0012: no-ops publish nothing).
            if self.entitled.len() != entitled || !self.session().same(&copy) {
                self.published = self.visible();
            }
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

    /// The connection dropped: connects again, once. Every call unanswered is failed, never sent
    /// again, and the Snapshot replaces the copy. When that fails the store is lost.
    fn reconnect(&mut self) {
        self.abandon_git();
        self.abandon_files();
        if self.reloading.take().is_some() {
            self.notice = Some(TurnSummary::Error(
                "the daemon restarted during /reload; run /reload again".into(),
            ));
        }
        // A dropped sender would leave its submission awaiting for good: answer each as refused.
        let mut failed = Vec::new();
        for (id, sender) in self.replies.drain() {
            failed.push(id);
            sender.send(Reply::Rejected {
                reason: Rejection::UnknownSession,
            });
        }
        // A root without turns has no Session Log to resume.
        let start = if self.session().id() == self.root
            && self.session().is_root_without_turns()
            && self.session().pending_restorations().is_empty()
        {
            OpenStart::New
        } else {
            OpenStart::Resume { id: self.root }
        };
        let open = OpenParams {
            start,
            ..self.open.clone()
        };
        match self.connection.reconnect(&open) {
            Ok((attached, version)) => {
                self.fold_attached(attached);
                // After the fold, which replaces the copy the error would be shown on. A Session
                // the Daemon reports with yolo on took the request before the drop.
                if self.session().yolo() {
                    self.yolo_asked = None;
                }
                for id in failed {
                    self.yolo_refused(id);
                }
                if self.restarting {
                    self.restarting = false;
                    let message = version.map_or_else(
                        || "Restarted".to_string(),
                        |version| format!("Restarted on miso {version}"),
                    );
                    self.notice = Some(TurnSummary::Notice(message));
                }
            }
            Err(error) => {
                self.restarting = false;
                self.lose(&format!("lost the daemon: {error}"));
            }
        }
    }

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
        }
    }

    fn result(&mut self, id: RequestId, result: ServerResult) {
        match result {
            ServerResult::Reply(reply) => self.reply(id, reply),
            ServerResult::Snapshot(snapshot) if snapshot.session.id() == self.root => {
                self.fold_snapshot(*snapshot);
            }
            ServerResult::Subagent(snapshot) if self.asking.contains_key(&id) => {
                self.asking.remove(&id);
                self.load_subagent(*snapshot);
            }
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
            | ServerResult::Subagent(_)
            | ServerResult::Hello(_)
            | ServerResult::Shutdown
            | ServerResult::Files(_)
            | ServerResult::Git(_)
            | ServerResult::Sessions(_) => {}
        }
    }

    /// Files the Session of a Subagent the store asked for: it becomes that Subagent's copy and is
    /// followed from the line it arrived at.
    fn load_subagent(&mut self, child: miso_client::ChildSnapshot) {
        let mut next = self.session().clone();
        if let Some((id, cursor)) = children::install_one(&mut next, &self.listed, child) {
            self.children.insert(id, cursor);
        }
        self.set_session(next);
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
        if let Some(subagent_id) = self.asking.remove(&id) {
            // A Subagent whose Session could not be loaded stays listed with no copy of its own.
            tracing::warn!(%subagent_id, %error, "a Subagent's Session could not be loaded");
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
        self.recovery = if self.send_call(id, ClientCall::Open(open)) {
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
        self.recovery = if self.send_call(id, attach) {
            Recovery::Attaching(id)
        } else {
            Recovery::Following
        };
    }

    /// Replaces the copy with the attach: its Session with its Live Changes applied, the Subagents
    /// the Snapshot listed, and each Subagent's Session the attach carried. Every other listed
    /// Subagent is asked for with `subagent` from `load_listed`.
    fn fold_attached(&mut self, attached: Attached) {
        let Attached {
            snapshot,
            subagents,
        } = attached;
        let Snapshot {
            seq,
            mut session,
            live,
            subagents: listed,
            context_breakdown,
            mcp,
            project_servers,
            sandbox,
            provider_pause,
        } = *snapshot;
        if sandbox.is_some() {
            self.sandbox = sandbox;
        }
        for change in &live {
            session = session.apply_live(change);
        }
        session = session.apply_live(&LiveChange::ProviderPause(provider_pause));
        session.live_mut().set_context_breakdown(context_breakdown);
        if let Some(mcp) = mcp {
            session = session.apply_live(&LiveChange::Mcp(mcp));
        }
        if let Some(summary) = project_servers {
            session = session.apply_live(&LiveChange::ProjectServers(Some(summary)));
        }
        // The Sessions it carried replace the copies held; the rest of the list is asked for. A
        // copy the store already held and the attach loaded no Session for is kept until the ask
        // is answered, so a store that cannot ask keeps what it had.
        let carried: Vec<Uuid> = subagents.iter().map(|child| child.session_id).collect();
        let held: Vec<Session> = self
            .session()
            .live()
            .children()
            .iter()
            .map(|(_, copy)| copy.clone())
            .collect();
        self.children = children::install(&mut session, held, &listed, subagents);
        self.root = session.id();
        self.listed = listed;
        self.appeared.clear();
        self.replica = Replica::new(seq, with_stored_settings(session));
        self.recovery = Recovery::Following;
        self.load_listed(&carried);
    }

    /// Replaces the copy with `snapshot`, its Session with its Live Changes applied, with no
    /// Subagent Session: each listed Subagent is asked for with `subagent`.
    fn fold_snapshot(&mut self, snapshot: Snapshot) {
        self.fold_attached(Attached::of(snapshot));
    }

    /// Asks for the Session of every listed Subagent the attach loaded no Session for (`carried`).
    /// Each answer is filed by `load_subagent`, and replaces any copy the store held before.
    fn load_listed(&mut self, carried: &[Uuid]) {
        if self.recovery != Recovery::Following {
            return;
        }
        let wanted: Vec<Uuid> = self
            .listed
            .iter()
            .map(|listed| listed.session_id)
            .filter(|id| !carried.contains(id) && !self.asking.values().any(|asked| asked == id))
            .collect();
        for subagent_id in wanted {
            let id = Uuid::new_v4();
            let call = ClientCall::Subagent(SubagentParams {
                session_id: self.root,
                subagent_id,
            });
            if self.send_call(id, call) {
                self.asking.insert(id, subagent_id);
            }
        }
    }

    /// Folds `update` into the copy, and notes the restorations committed lines added: a later
    /// batch that added none leaves them, for the `PreparationFailed` that follows.
    fn fold(&mut self, update: &SessionUpdate) -> Result<(), NeedsAttach> {
        let before = self.session().clone();
        let committed = matches!(update, SessionUpdate::Committed(_));
        self.replica.apply(update)?;
        if committed && !self.session().same(&before) {
            let added: Vec<TurnId> = pending_ids(self.session())
                .filter(|id| !pending_ids(&before).any(|held| held == *id))
                .collect();
            if !added.is_empty() {
                self.appeared = added;
            }
        }
        // Only the settings differ from what the copy folded: they keep what the Daemon stored.
        let shown = with_stored_settings(self.session().clone());
        if !shown.same(self.session()) {
            self.set_session(shown);
        }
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

    fn replace(&mut self, next: Session) {
        self.set_session(with_stored_settings(next));
    }

    /// Makes `next` the copy, at the line the copy had folded.
    fn set_session(&mut self, next: Session) {
        self.replica = Replica::new(self.replica.seq(), next);
    }

    /// Shows `message` as the Agent's error, until the next Snapshot replaces it.
    fn show_error(&mut self, message: &str) {
        let error = LiveChange::Error(Some(AgentError::Other(message.to_owned())));
        self.replace(self.session().apply_live(&error));
    }

    /// The connection is gone for good: nothing more is sent or answered.
    fn lose(&mut self, message: &str) {
        self.lost = true;
        self.abandon_git();
        self.abandon_files();
        // Dropping the senders settles every pending request as failed.
        self.replies.clear();
        self.show_error(message);
    }

    /// The copy without the Pending Restorations this store is not entitled to.
    fn visible(&self) -> Session {
        let pending = self.session().pending_restorations();
        let shown: imbl::Vector<RestoredUserTurn> = pending
            .iter()
            .filter(|turn| self.entitled.contains(&turn.turn_id))
            .cloned()
            .collect();
        if shown.len() == pending.len() {
            return self.session().clone();
        }
        let set = |turns| SessionEvent::SessionSet(SessionField::Restorations(turns));
        self.session().fold(&set(shown)).unwrap_or_else(|error| {
            // Fail closed: show none rather than another Client's restoration.
            tracing::warn!(%error, "could not hide restorations; showing none");
            self.session()
                .fold(&set(imbl::Vector::new()))
                .unwrap_or_default()
        })
    }
}

fn pending_ids(session: &Session) -> impl Iterator<Item = TurnId> + '_ {
    session
        .pending_restorations()
        .iter()
        .map(|turn| turn.turn_id)
}

/// `session` with the runtime model and effort a Session's serde skips: the model the loop
/// stored (at start and on every switch), else the saved one, and the saved effort.
fn with_stored_settings(session: Session) -> Session {
    let config = session.live().config().cloned();
    let model = stored_model(&session)
        .cloned()
        .or_else(|| config.as_ref().map(|config| config.effective_model()));
    let Some(model) = model else {
        return session;
    };
    let reasoning_effort = match &config {
        Some(config) => config.effective_reasoning_effort(),
        None => session.settings().reasoning_effort,
    };
    let settings = CallSettings {
        model,
        reasoning_effort,
    };
    if *session.settings() == settings {
        return session;
    }
    let mut draft = SessionDraft::new(session);
    *draft.settings_mut() = settings;
    draft.into_parts().0
}

impl AgentStore {
    /// A store whose Agent is the Daemon behind `connection`. `open` is the open the Client made
    /// (its directory and environment), and `attached` what the Client's attach answered: the root
    /// and each Subagent it had loaded.
    pub fn remote(
        connection: Box<dyn DaemonConnection>,
        open: OpenParams,
        attached: Attached,
    ) -> Self {
        let remote = Remote::new(connection, open, attached);
        let root = Some(remote.published().clone());
        Self {
            state: AgentState {
                root,
                ..AgentState::default()
            },
            remote,
        }
    }

    /// Folds what the Daemon sent since the last frame into the copy: the Runtime calls it once
    /// per frame, before it observes the Agent.
    pub fn drain_inbound(&mut self) {
        self.remote.drain();
    }
}
