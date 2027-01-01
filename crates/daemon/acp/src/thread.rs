//! One ACP thread: a Daemon connection that holds one root Session, and the one task that owns it.
//!
//! The owner task folds what the Daemon sends into a Replica of the root,
//! compares the root with what the editor was sent and sends the difference, whichever Client
//! caused the change. Everything that changes the thread arrives as an `Input` on one channel: the
//! Daemon's messages and the editor's calls. Nothing is shared with the task but its
//! failure, so no lock is held across an await.
//!
//! Blocking Client calls never run on a tokio worker. The read of the Daemon and the open of a
//! Session run on plain OS threads, because a runtime waits for its blocking tasks when it drops:
//! the read ends when the owner lets go of its connection, which the editor hanging up does.
//!
//! Each Subagent is a child thread when the editor shows them: announced on the root's thread before
//! anything else is sent for it, then followed from a Replica of its own, and set idle when it
//! ends. Its approvals are asked on it. Without child threads, nothing of it is shown, and its
//! approvals are asked on the root's thread, though the decision still goes to the Subagent.
//!
//! An attach only lists the Subagents; their turns are asked for after it (`loads`). `load`
//! is answered once the editor was sent them all.
//!
//! A lag, a closed feed and an update that does not fold are recovered by asking the Daemon for a
//! Snapshot (`recover`), which is compared with what the editor was sent. A lost Daemon is
//! waited for, and the same Session resumed, while what the editor asks is held. A running prompt
//! stays open and ends with the turn the new Daemon continues, unless the Snapshot has no item of
//! it or the loaded root will not answer it, and this Client sends no prompt again. A thread that
//! cannot recover ends, keeps the reason and answers later calls with it.
//!
//! The editor's changes of an option go to the Daemon as the requests they are, and are answered
//! when it replies. Which providers are signed in is read once with a `/config` submission, when the
//! Session shows no error or preparation failure, which a submission would clear for every Client.
//!
//! An undecided folder is asked about once, before a thread opens, as a form attached to the call
//! that opens it (`trust`).
//!
//! The editor can open a session it has open already (`session/load` after `session/new`, or a
//! thread reopened). The new thread takes the id and the old one ends the same way, with the reason
//! `REPLACED`: its connection closes and its open prompts get that error. It cancels nothing, so
//! what the Daemon runs goes on, and the new thread, attached first, keeps the root alive.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, OnceLock};

use agent_client_protocol::v1::schema::{
    AvailableCommandsUpdate, ClientCapabilities, ContentBlock, ContentChunk, PromptResponse,
    SessionConfigId, SessionConfigOption, SessionConfigOptionValue, SessionId, SessionNotification,
    SessionUpdate, SetSessionConfigOptionResponse, StopReason,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::convert;
use super::error::internal;
use super::requests::Requests;
use super::sent::Sent;
use miso_client::{
    Answer, Assembly, ClientCall, ClientMessage, ConnectError, Follow, Inbound, REASON_GRACE,
    Replicas, RequestParams, Seated, ServerMessage, ServerResult, Update, running,
};
use miso_core::definitions::AgentCatalog;
use miso_core::protocol::{Action, Reply, RequestId};
use miso_core::types::{ItemId, TurnId};
use miso_core::workspace::WorkspaceResolver;

/// Why a thread that the editor opened again has ended.
const REPLACED: &str = "this session was opened again";
/// What the editor is told of a request the Daemon stopped answering: the Daemon said it is
/// stopping (`miso stop`), so the thread waits for the editor's next prompt.
const DAEMON_STOPPED: &str = "the daemon stopped";
/// What the editor is told of a call that needs a Daemon to be running when the last one it had
/// said it is stopping: only a prompt or opening a Session starts one again.
pub(super) const STOPPED_HINT: &str = "the daemon stopped; send a prompt to start it again";

/// Whether a Daemon this editor connection's threads follow said it is stopping (`miso stop`),
/// as the last thing this process heard of a Daemon.
///
/// A thread's notice sets it; a thread that wakes or a Session that opens ends it, because a
/// Daemon is running again. While it is held, a call the editor makes for a list only asks a
/// Daemon that is already running: refreshing a list is not the user asking for one to be
/// started.
#[derive(Clone, Default)]
pub(super) struct Stopped(Arc<AtomicBool>);

impl Stopped {
    /// A thread heard the Daemon say it is stopping.
    pub(super) fn heard(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// A Daemon answered this process again: a thread woke, or a Session opened.
    pub(super) fn ended(&self) {
        self.0.store(false, Ordering::Release);
    }

    /// Whether the last word of the Daemon was that it is stopping.
    pub(super) fn held(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

mod children;
mod editor;
mod loads;
mod options;
mod recover;
mod trust;

pub(super) use children::{Children, Subagents};
use recover::{Away, Failure, Recovery, Restore, read_daemon, write_daemon};
pub(super) use recover::{Link, Reach};
pub(super) use trust::{Settled, settle};

/// What the owner of a thread is told.
enum Input {
    Daemon(Inbound),
    /// A `session/prompt`: its text, and where the answer goes.
    Prompt {
        text: String,
        responder: Responder<PromptResponse>,
    },
    Cancel,
    /// `session/set_config_option`, as the action it asks for.
    Change {
        action: Action,
        responder: Responder<SetSessionConfigOptionResponse>,
    },
    /// How the wait for a Daemon that was lost ended.
    Reopened(Box<Result<Seated, ConnectError>>),
    /// The editor opened this session again: wakes an owner that waits.
    Replaced,
    /// The editor answered request `ticket` about `item` of Session `session`; `None` when it
    /// decided nothing.
    Answered {
        session: Uuid,
        item: ItemId,
        ticket: Uuid,
        action: Option<Action>,
    },
}

/// Whether the editor shows forms, as it said when it initialized: with none, the questions that
/// a prompt of its own waits on are declined.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Forms {
    Supported,
    #[default]
    Unsupported,
}

impl From<&ClientCapabilities> for Forms {
    fn from(capabilities: &ClientCapabilities) -> Self {
        match &capabilities.elicitation {
            Some(elicitation) if elicitation.supports_form() => Self::Supported,
            _ => Self::Unsupported,
        }
    }
}

/// Why the owner stopped.
enum Stop {
    Failed(Failure),
    /// The editor opened the session again: a thread of the same id took its place.
    Replaced,
    /// The editor is gone: there is no one to tell.
    Quiet,
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// Where a Session's files are: its Workspace Root, and the Agents a File Reference must not be
/// mistaken for.
pub(super) struct Workspace {
    pub(super) root: PathBuf,
    pub(super) agents: AgentCatalog,
}

impl Workspace {
    /// The path of `absolute` relative to the Workspace Root, when it names a file inside it.
    /// Paths are compared as resolved, so a symlink or `..` out of the root is outside; a file
    /// that does not exist and a directory (the Agent cannot read one) are not files.
    pub(super) fn file(&self, absolute: &Path) -> Option<PathBuf> {
        let resolved = WorkspaceResolver::new(&self.root)
            .ok()?
            .resolve(absolute)
            .ok()?;
        resolved
            .execution_path()
            .is_file()
            .then(|| resolved.relative_path().to_path_buf())
    }
}

/// What the editor is offered to type and what it shows.
pub(super) struct Editor {
    pub(super) commands: Option<AvailableCommandsUpdate>,
    pub(super) forms: Forms,
    /// What it has of the Subagents it shows as child threads.
    pub(super) children: Children,
    /// What it is told when the thread starts, because it cannot show it.
    pub(super) notice: Option<String>,
}

/// An open thread, as the editor's calls reach it.
#[derive(Clone)]
pub(super) struct Thread {
    workspace: Arc<Workspace>,
    failure: Arc<OnceLock<String>>,
    inputs: mpsc::UnboundedSender<Input>,
}

impl Thread {
    /// Why the thread ended, once it has.
    pub(super) fn failure(&self) -> Option<&str> {
        self.failure.get().map(String::as_str)
    }

    /// The editor opened this session again, so this thread has ended: later calls to it are
    /// answered with why, and its owner sends nothing more, answers its open prompts and lets go of
    /// its connection. The Daemon goes on with what it runs.
    pub(super) fn replaced(&self) {
        let _ = self.failure.set(REPLACED.to_owned());
        let _ = self.inputs.send(Input::Replaced);
    }

    /// `session/prompt`: the owner answers `responder` once the prompt has ended. A thread that
    /// has ended answers at once, with why; a prompt that cannot be sent is refused, and the
    /// thread is as it was.
    pub(super) fn prompt(
        &self,
        blocks: &[ContentBlock],
        responder: Responder<PromptResponse>,
    ) -> Result<(), Error> {
        if let Some(reason) = self.failure() {
            return responder.respond_with_error(internal(reason));
        }
        let text = match convert::prompt_text(
            blocks,
            &|path| self.workspace.file(path),
            &self.workspace.agents,
        ) {
            Ok(text) => text,
            Err(error) => return responder.respond_with_error(error),
        };
        let Err(mpsc::error::SendError(Input::Prompt { responder, .. })) =
            self.inputs.send(Input::Prompt { text, responder })
        else {
            return Ok(());
        };
        let reason = self.failure().unwrap_or("this session has ended");
        responder.respond_with_error(internal(reason))
    }

    /// `session/set_config_option`: the owner answers `responder` when the Daemon has. A change
    /// that names no option or a value the option cannot take is refused here. A thread whose
    /// Daemon is stopped refuses it in the owner, which reaches it before any prompt sent after
    /// the notice: one sent before it woke the thread, and finds the Daemon stopped.
    pub(super) fn set_option(
        &self,
        option: &SessionConfigId,
        value: &SessionConfigOptionValue,
        responder: Responder<SetSessionConfigOptionResponse>,
    ) -> Result<(), Error> {
        if let Some(reason) = self.failure() {
            return responder.respond_with_error(internal(reason));
        }
        let action = match convert::option_action(&option.0, value) {
            Ok(action) => action,
            Err(error) => return responder.respond_with_error(error),
        };
        let Err(mpsc::error::SendError(Input::Change { responder, .. })) =
            self.inputs.send(Input::Change { action, responder })
        else {
            return Ok(());
        };
        let reason = self.failure().unwrap_or("this session has ended");
        responder.respond_with_error(internal(reason))
    }

    /// `session/cancel`, a notification: nobody is told if there is nothing to stop. A thread
    /// whose Daemon is stopped has nothing to stop, and its owner sends nothing for it.
    pub(super) fn cancel(&self) {
        if let Some(reason) = self.failure() {
            tracing::info!(reason, "cancel for a thread that has ended");
        } else if self.inputs.send(Input::Cancel).is_err() {
            tracing::info!("cancel for a thread that has ended");
        }
    }
}

/// Answers the call that opened a thread, with the options of its answer or why it failed.
pub(super) type Answering =
    Box<dyn FnOnce(Result<Vec<SessionConfigOption>, Error>) -> Result<(), Error> + Send>;

/// The task that owns one thread's state.
pub(super) struct Owner {
    pub(super) id: SessionId,
    cx: ConnectionTo<Client>,
    /// The Skills offered as commands, until `start` sends them.
    commands: Option<AvailableCommandsUpdate>,
    /// What the editor is told once, when `start` runs.
    notice: Option<String>,
    /// Calls for the Daemon, written in order by a thread of its own so that the owner never waits
    /// on the socket. Dropping it ends that thread and closes the connection, which releases the
    /// read of the Daemon.
    outbox: std_mpsc::Sender<ClientMessage>,
    /// How to connect to the Daemon again.
    reach: Reach,
    /// The Session's Workspace Root, which it is resumed from: a folder inside it, where the thread
    /// was opened, may have become a repository of its own since.
    workspace_root: PathBuf,
    recovery: Recovery,
    /// The root that is being put together, while `recovery` is `Assembling`.
    assembly: Option<Assembly>,
    /// The finished Subagents still to load, one at a time.
    finished: loads::Finished,
    /// The call that opened the thread, while it waits for the Subagents it replays.
    answering: Option<Answering>,
    /// Set from a drop or a stop until the thread is back.
    away: Option<Away>,
    restore: Restore,
    inputs: mpsc::UnboundedReceiver<Input>,
    follow: Follow,
    sent: Sent,
    /// What the editor is asked, by the tool item it is about.
    requests: Requests,
    forms: Forms,
    children: Children,
    /// The editor's open `session/set_config_option` calls, by the request that asked for each.
    changes: HashMap<RequestId, Responder<SetSessionConfigOptionResponse>>,
    providers: options::Read,
    /// Where the editor's answers go. Weak, so that it does not keep the owner's inputs open.
    feed: mpsc::WeakUnboundedSender<Input>,
    /// The editor's open `session/prompt` calls, by the request that submitted each.
    answers: HashMap<RequestId, Responder<PromptResponse>>,
    failure: Arc<OnceLock<String>>,
    /// What this editor connection's threads last heard of the Daemon: that it is stopping.
    stopped: Stopped,
}

impl Owner {
    /// A thread on the Daemon connection `link`, which follows `replicas`, and the owner that
    /// runs it once the editor has its id. `sent` is what the editor already has; `workspace` is
    /// where the Session's files are, and `editor` what it is offered and shows.
    pub(super) fn new(
        id: SessionId,
        cx: ConnectionTo<Client>,
        link: Link,
        replicas: Replicas,
        sent: Sent,
        workspace: Workspace,
        editor: Editor,
    ) -> Result<(Thread, Self), Error> {
        let Editor {
            commands,
            forms,
            children,
            notice,
        } = editor;
        let Link {
            client,
            reach,
            stopped,
        } = link;
        let (sending, receiving) = client.split();
        let (feed, inputs) = mpsc::unbounded_channel();
        read_daemon(receiving, feed.clone()).map_err(Error::into_internal_error)?;
        let outbox = write_daemon(sending).map_err(Error::into_internal_error)?;
        let failure = Arc::new(OnceLock::new());
        let owner = Self {
            id,
            cx,
            commands,
            notice,
            outbox,
            reach,
            workspace_root: workspace.root.clone(),
            recovery: Recovery::Following,
            assembly: None,
            finished: loads::Finished::default(),
            answering: None,
            away: None,
            restore: Restore::default(),
            inputs,
            follow: Follow::new(replicas),
            sent,
            requests: Requests::default(),
            forms,
            children,
            changes: HashMap::new(),
            providers: options::Read::Wanted,
            feed: feed.downgrade(),
            answers: HashMap::new(),
            failure: failure.clone(),
            stopped,
        };
        let thread = Thread {
            workspace: Arc::new(workspace),
            failure,
            inputs: feed,
        };
        Ok((thread, owner))
    }

    /// Runs the owner on the editor's connection, ending with it. The call that opened the thread
    /// was answered already, so that the editor has its id, unless `answering` is given: then the
    /// owner answers it once the editor was sent every Subagent.
    pub(super) fn start(mut self, answering: Option<Answering>) -> Result<(), Error> {
        self.answering = answering;
        self.cx.clone().spawn(self.run())
    }

    /// Offers the Skills as commands, which the Session's catalog fixes for as long as it is live,
    /// and says what the editor cannot show, once.
    fn announce(&mut self) -> Result<(), Stop> {
        if let Some(commands) = self.commands.take() {
            let update = SessionUpdate::AvailableCommandsUpdate(commands);
            self.cx
                .send_notification(SessionNotification::new(self.id.clone(), update))
                .map_err(|_| Stop::Quiet)?;
        }
        if let Some(notice) = self.notice.take() {
            let update = SessionUpdate::AgentMessageChunk(ContentChunk::new(notice.into()));
            self.cx
                .send_notification(SessionNotification::new(self.id.clone(), update))
                .map_err(|_| Stop::Quiet)?;
        }
        Ok(())
    }

    async fn run(mut self) -> Result<(), Error> {
        // An error returned here would close the editor's connection: this thread's end is its own.
        let ended = self.follow().await;
        self.requests.withdraw_all();
        match ended {
            Err(Stop::Failed(failure)) => {
                tracing::warn!(%failure, session = %self.id, "ending the thread");
                let reason = failure.to_string();
                let _ = self.failure.set(reason.clone());
                self.fail_prompts(&reason);
            }
            Err(Stop::Replaced) => self.fail_prompts(REPLACED),
            Ok(()) | Err(Stop::Quiet) => {}
        }
        Ok(())
    }

    async fn follow(&mut self) -> Result<(), Stop> {
        if self.answering.is_none() {
            self.announce()?;
        }
        self.send_updates()?;
        self.load_listed();
        self.sync_requests();
        self.read_providers();
        // When the prompts that wait for a reason give up: messages that change nothing do not
        // push it back.
        let mut deadline: Option<tokio::time::Instant> = None;
        loop {
            if !self.follow.replicas().is_loading()
                && let Some(answering) = self.answering.take()
            {
                answering(Ok(self.options())).map_err(|_| Stop::Quiet)?;
                self.announce()?;
                self.sync_requests();
                self.read_providers();
            }
            // A thread that is away hears of no reason, and a root that is not whole judges none,
            // so neither gives up waiting for one.
            let whole = !matches!(self.recovery, Recovery::Assembling(_));
            let input = if whole && self.away.is_none() && self.follow.prompts().awaiting_reason() {
                let at =
                    *deadline.get_or_insert_with(|| tokio::time::Instant::now() + REASON_GRACE);
                let Ok(input) = tokio::time::timeout_at(at, self.inputs.recv()).await else {
                    deadline = None;
                    self.follow.prompts().quiet();
                    self.answer()?;
                    continue;
                };
                input
            } else {
                deadline = None;
                self.inputs.recv().await
            };
            match input {
                Some(Input::Daemon(inbound)) => self.daemon(inbound)?,
                Some(Input::Reopened(outcome)) => self.reopened(*outcome)?,
                Some(Input::Replaced) => return Err(Stop::Replaced),
                Some(input) if self.away.is_some() => self.hold(input)?,
                Some(input) => self.editor_input(input)?,
                None => return Ok(()),
            }
        }
    }

    /// Deals with a call of the editor.
    fn editor_input(&mut self, input: Input) -> Result<(), Stop> {
        match input {
            Input::Prompt { text, responder } => self.prompt(text, responder)?,
            Input::Cancel => self.cancel(),
            Input::Change { action, responder } => {
                self.restore.shown.overridden_by(&action);
                self.change(action, responder);
            }
            Input::Answered {
                session,
                item,
                ticket,
                action,
            } => self.answered(session, item, ticket, action),
            // The loop takes these itself, and they are never held.
            Input::Daemon(_) | Input::Reopened(_) | Input::Replaced => {}
        }
        Ok(())
    }

    fn daemon(&mut self, inbound: Inbound) -> Result<(), Stop> {
        let answered = answered(&inbound);
        match inbound {
            // While a Snapshot is awaited, what arrives is older than it.
            Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) => {
                match self.recovery {
                    Recovery::Following => self.session_update(session_id, update)?,
                    Recovery::Assembling(_) => self.assembling(session_id, update)?,
                    Recovery::Opening(_) | Recovery::Attaching(..) => {}
                }
            }
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Turns(reply),
            }) => self.turns_answered(id, *reply)?,
            Inbound::Message(ServerMessage::Result { id, result }) if self.recovering(id) => {
                self.recovered(result)?;
            }
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Reply(reply),
            }) => {
                if self.settled(id, &reply)? {
                    self.send_updates()?;
                } else {
                    self.follow.prompts().replied(id, &reply);
                }
            }
            Inbound::Message(ServerMessage::Error {
                id: Some(id),
                error,
            }) => {
                if !self.turns_refused(id, &error)? {
                    self.recovery_refused(id, &error)?;
                    self.refused(id, error.to_string());
                }
            }
            Inbound::Message(ServerMessage::DaemonStopped) => {
                tracing::info!(session = %self.id, "the daemon is stopping");
                self.stopped(DAEMON_STOPPED);
                return Ok(());
            }
            // An editor has nowhere to show it.
            Inbound::Message(ServerMessage::SelfUpdateStatus(_)) => {}
            Inbound::Message(message) => tracing::warn!(?message, "an answer nobody waits for"),
            Inbound::Malformed(fault) => {
                tracing::warn!(%fault, "the daemon sent a line that is not a message");
                if let Some(id) = fault.id
                    && !self.turns_refused(id, &fault.error)?
                {
                    self.recovery_refused(id, &fault.error)?;
                    self.refused(id, fault.to_string());
                }
            }
            Inbound::Disconnected(error) => {
                tracing::warn!(?error, "lost the daemon");
                // Nothing can be sent until the thread is back.
                return self.reconnect();
            }
        }
        if let Some((id, refusal)) = answered {
            self.answered_while_away(id, refusal)?;
        }
        // Nothing is judged by a root that is not whole.
        if matches!(self.recovery, Recovery::Assembling(_)) {
            return Ok(());
        }
        // A refused Cancel waits for the lines that moved its turn, which may come after the refusal.
        let again = RequestId::new_v4();
        if let Some(turn_id) = self.follow.retry(again) {
            self.send_cancel(again, turn_id);
        }
        self.answer()
    }

    /// An update of the feed of Session `session_id`: the root's, or a Subagent's.
    fn session_update(&mut self, session_id: Uuid, update: Update) -> Result<(), Stop> {
        let changed = match self.follow.apply(session_id, update) {
            Ok(changed) => changed,
            Err(gap) => return self.gap(gap),
        };
        if changed {
            self.restore
                .shown
                .shown_by(&self.follow.replicas().root().into());
            self.send_updates()?;
            self.acknowledge();
            self.sync_requests();
            self.read_providers();
        }
        Ok(())
    }

    /// Submits the editor's text as a Composer Submission, as the TUI does.
    fn prompt(&mut self, text: String, responder: Responder<PromptResponse>) -> Result<(), Stop> {
        let id = RequestId::new_v4();
        self.follow.begin(id, &text);
        self.answers.insert(id, responder);
        let action = Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text,
        };
        if !self.send(id, action) {
            self.follow.prompts().refused(id, Failure::Lost.to_string());
        }
        self.answer()
    }

    /// `session/cancel`: stops the root's work, as the TUI's Stop does, and a switch of provider
    /// that would refuse the next prompt. It names the latest turn
    /// this thread knows, so a prompt sent just before it, whose turn is not here yet, is stopped
    /// too: the Daemon applies requests in the order they were sent.
    fn cancel(&mut self) {
        if !self.follow.prompts().is_open()
            && !running(self.follow.replicas().root())
            && !self.switching()
        {
            tracing::info!(session = %self.id, "cancel with nothing running");
            return;
        }
        let id = RequestId::new_v4();
        let turn_id = self.follow.cancelling(id);
        self.send_cancel(id, turn_id);
    }

    fn send_cancel(&self, id: RequestId, turn_id: TurnId) {
        if !self.send(id, Action::Cancel { turn_id }) {
            tracing::warn!(session = %self.id, "could not send the cancel");
        }
    }

    /// Acknowledges the Pending Restorations that hold only what this thread sent, so that they do
    /// not wait for a TUI that would never show them.
    fn acknowledge(&mut self) {
        let session_id = self.session();
        let turn_ids = self.follow.acknowledgeable();
        if !turn_ids.is_empty() {
            let action = Action::AcknowledgeRestoration {
                session_id,
                turn_ids,
            };
            self.send(RequestId::new_v4(), action);
        }
    }

    /// Sends `action` for the root as request `id`; whether the writer is still there.
    fn send(&self, id: RequestId, action: Action) -> bool {
        self.send_to(self.follow.replicas().root().id(), id, action)
    }

    /// Sends `action` for Session `session`, the root or one of its Subagents, as request `id`.
    fn send_to(&self, session_id: Uuid, id: RequestId, action: Action) -> bool {
        self.send_call(
            id,
            ClientCall::Request(RequestParams { session_id, action }),
        )
    }

    /// Sends `call` to the Daemon as message `id`; whether the writer is still there.
    fn send_call(&self, id: RequestId, call: ClientCall) -> bool {
        self.outbox.send(ClientMessage { id, call }).is_ok()
    }

    /// Answers the prompts that have ended. The updates that belong to them were sent by this task
    /// before, so they reach the editor first.
    fn answer(&mut self) -> Result<(), Stop> {
        for (id, answer) in self.follow.settle(Replicas::subagents_unfinished) {
            if let Some(responder) = self.answers.remove(&id) {
                respond(responder, answer).map_err(|_| Stop::Quiet)?;
            }
        }
        Ok(())
    }

    /// Ends every prompt and change of an option that is open with `reason`.
    fn fail_running(&mut self, reason: &str) {
        for (id, _) in self.follow.prompts().fail_all(reason) {
            if let Some(responder) = self.answers.remove(&id) {
                let _ = responder.respond_with_error(internal(reason));
            }
        }
        self.fail_changes(reason);
    }

    /// Ends every change of an option that is open with `reason`.
    fn fail_changes(&mut self, reason: &str) {
        for (_, responder) in self.changes.drain() {
            let _ = responder.respond_with_error(internal(reason));
        }
    }

    /// Ends every prompt and change of an option, open or still on its way, with the reason the
    /// thread ended.
    fn fail_prompts(&mut self, reason: &str) {
        if let Some(answering) = self.answering.take() {
            let _ = answering(Err(internal(reason)));
        }
        self.fail_running(reason);
        let mut unsent = self.take_held();
        self.inputs.close();
        while let Ok(input) = self.inputs.try_recv() {
            unsent.push(input);
        }
        fail_inputs(unsent, reason);
    }

    /// The id of the Session this thread follows.
    pub(super) fn session(&self) -> Uuid {
        self.follow.replicas().root().id()
    }

    /// The options the editor is answered a call that opens this thread with.
    pub(super) fn options(&mut self) -> Vec<SessionConfigOption> {
        self.sent.options(self.follow.replicas().root())
    }

    /// Sends the editor what it lacks of the root, unless the editor opened the session again: the
    /// thread that took its place sends from now on.
    fn send_updates(&mut self) -> Result<(), Stop> {
        if self.failure.get().is_some() {
            return Err(Stop::Replaced);
        }
        let replicas = self.follow.replicas();
        let root = self.sent.compare(replicas.root(), self.follow.ours());
        let on_root = root.into_iter().map(|update| (None, update));
        for (child, update) in on_root.chain(self.children.compare(replicas)) {
            let session =
                child.map_or_else(|| self.id.clone(), |id| SessionId::new(id.to_string()));
            self.cx
                .send_notification(SessionNotification::new(session, update))
                .map_err(|_| Stop::Quiet)?;
        }
        // A finished Subagent's Session is held only until the editor has it.
        for id in self.follow.replicas_mut().unload_finished() {
            self.children.release(id);
        }
        Ok(())
    }
}

/// Ends the prompts and changes of an option among `inputs`, which were never sent, with `reason`.
fn fail_inputs(inputs: Vec<Input>, reason: &str) {
    for input in inputs {
        match input {
            Input::Prompt { responder, .. } => {
                let _ = responder.respond_with_error(internal(reason));
            }
            Input::Change { responder, .. } => {
                let _ = responder.respond_with_error(internal(reason));
            }
            _ => {}
        }
    }
}

/// The request `inbound` answers, if it answers one, and why it was refused if it was.
fn answered(inbound: &Inbound) -> Option<(RequestId, Option<String>)> {
    match inbound {
        Inbound::Message(ServerMessage::Result { id, result }) => {
            let refusal = match result {
                ServerResult::Reply(Reply::Rejected { reason }) => Some(reason.to_string()),
                ServerResult::Reply(Reply::Failed { message }) => Some(message.clone()),
                _ => None,
            };
            Some((*id, refusal))
        }
        Inbound::Message(ServerMessage::Error {
            id: Some(id),
            error,
        }) => Some((*id, Some(error.to_string()))),
        Inbound::Malformed(fault) => fault.id.map(|id| (id, Some(fault.to_string()))),
        _ => None,
    }
}

/// Answers `responder` as `answer` says.
fn respond(responder: Responder<PromptResponse>, answer: Answer) -> Result<(), Error> {
    match answer {
        Answer::Finished => responder.respond(PromptResponse::new(StopReason::EndTurn)),
        Answer::Cancelled => responder.respond(PromptResponse::new(StopReason::Cancelled)),
        Answer::Failed(message) => responder.respond_with_error(internal(&message)),
    }
}
