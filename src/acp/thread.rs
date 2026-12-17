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
//!
//! The editor can open a session it has open already (`session/load` after `session/new`, or a
//! thread reopened). The new thread takes the id and the old one ends the same way, with the reason
//! `REPLACED`: its connection closes and its open prompts get that error. It cancels nothing, so
//! what the Daemon runs goes on, and the new thread, attached first, keeps the root alive.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use agent_client_protocol::v1::schema::{
    AvailableCommandsUpdate, ClientCapabilities, ContentBlock, ElicitationAction, PromptResponse,
    RequestPermissionOutcome, SessionId, SessionNotification, SessionUpdate, StopReason,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error, ErrorCode};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::convert;
use super::prompt::{Answer, Prompts, running};
use super::replicas::{Failure, Replicas};
use super::requests::{Kind, Requests};
use super::sent::Sent;
use crate::agent::definitions::AgentCatalog;
use crate::agent::protocol::{Action, QuestionId, QuestionResponse, RequestId};
use crate::agent::question::{QuestionReply, ValidatedQuestionRequest};
use crate::agent::types::{ItemId, TurnId};
use crate::client::{self, Client as Daemon, Inbound, Receiving};
use crate::identity::Same;
use crate::protocol::{
    ClientCall, ClientMessage, RequestParams, ServerMessage, ServerResult, Update,
};
use crate::tool::WorkspaceResolver;

/// How long a stopped prompt waits for the reason the Daemon gives right after: an error is sent
/// in the commit that follows the one that interrupted the turn.
const REASON_GRACE: Duration = Duration::from_millis(300);

/// Why a thread that the editor opened again has ended.
const REPLACED: &str = "this session was opened again";

/// What the owner of a thread is told.
enum Input {
    Daemon(Inbound),
    Prompt(PromptCall),
    Cancel,
    /// The editor opened this session again: wakes an owner that waits.
    Replaced,
    /// The editor answered request `ticket` about `item`; `None` when it failed.
    Answered {
        item: ItemId,
        ticket: Uuid,
        outcome: Option<RequestPermissionOutcome>,
    },
    /// The editor answered the form request `ticket` about `item`; `None` when it failed.
    Form {
        item: ItemId,
        ticket: Uuid,
        action: Option<ElicitationAction>,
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

/// A `session/prompt`: its text, and where the answer goes.
struct PromptCall {
    text: String,
    responder: Responder<PromptResponse>,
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
        let call = PromptCall { text, responder };
        let Err(mpsc::error::SendError(Input::Prompt(call))) =
            self.inputs.send(Input::Prompt(call))
        else {
            return Ok(());
        };
        let reason = self.failure().unwrap_or("this session has ended");
        call.responder.respond_with_error(internal(reason))
    }

    /// `session/cancel`, a notification: nobody is told if there is nothing to stop.
    pub(super) fn cancel(&self) {
        if let Some(reason) = self.failure() {
            tracing::info!(reason, "cancel for a thread that has ended");
        } else if self.inputs.send(Input::Cancel).is_err() {
            tracing::info!("cancel for a thread that has ended");
        }
    }
}

/// The task that owns one thread's state.
pub(super) struct Owner {
    pub(super) id: SessionId,
    cx: ConnectionTo<Client>,
    /// The Skills offered as commands, until `start` sends them.
    commands: Option<AvailableCommandsUpdate>,
    /// Calls for the Daemon, written in order by a thread of its own so that the owner never waits
    /// on the socket. Dropping it ends that thread and closes the connection, which releases the
    /// read of the Daemon.
    outbox: std_mpsc::Sender<ClientMessage>,
    inputs: mpsc::UnboundedReceiver<Input>,
    replicas: Replicas,
    sent: Sent,
    prompts: Prompts,
    /// What the editor is asked, by the tool item it is about.
    requests: Requests,
    forms: Forms,
    /// Where the editor's answers go. Weak, so that it does not keep the owner's inputs open.
    feed: mpsc::WeakUnboundedSender<Input>,
    /// The editor's open `session/prompt` calls, by the request that submitted each.
    answers: HashMap<RequestId, Responder<PromptResponse>>,
    failure: Arc<OnceLock<String>>,
}

impl Owner {
    /// A thread on the Daemon connection `client`, which follows `replicas`, and the owner that
    /// runs it once the editor has its id. `sent` is what the editor already has; `workspace` is
    /// where the Session's files are, and `editor` what it is offered and shows.
    pub(super) fn new(
        id: SessionId,
        cx: ConnectionTo<Client>,
        client: Daemon,
        replicas: Replicas,
        sent: Sent,
        workspace: Workspace,
        editor: Editor,
    ) -> Result<(Thread, Self), Error> {
        let Editor { commands, forms } = editor;
        let (sending, receiving) = client.split();
        let (feed, inputs) = mpsc::unbounded_channel();
        read_daemon(receiving, feed.clone()).map_err(Error::into_internal_error)?;
        let outbox = write_daemon(sending).map_err(Error::into_internal_error)?;
        let failure = Arc::new(OnceLock::new());
        let owner = Self {
            id,
            cx,
            commands,
            outbox,
            inputs,
            replicas,
            sent,
            prompts: Prompts::default(),
            requests: Requests::default(),
            forms,
            feed: feed.downgrade(),
            answers: HashMap::new(),
            failure: failure.clone(),
        };
        let thread = Thread {
            workspace: Arc::new(workspace),
            failure,
            inputs: feed,
        };
        Ok((thread, owner))
    }

    /// Offers the Skills as commands, which the Session's catalog fixes for as long as it is live,
    /// then runs the owner on the editor's connection, ending with it. Called after the call that
    /// opened the thread was answered, so the editor has its id.
    pub(super) fn start(mut self) -> Result<(), Error> {
        if let Some(commands) = self.commands.take() {
            let update = SessionUpdate::AvailableCommandsUpdate(commands);
            self.cx
                .send_notification(SessionNotification::new(self.id.clone(), update))?;
        }
        self.cx.clone().spawn(self.run())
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
        self.send_updates()?;
        self.sync_requests();
        loop {
            let input = if self.prompts.awaiting_reason() {
                let Ok(input) = tokio::time::timeout(REASON_GRACE, self.inputs.recv()).await else {
                    self.prompts.quiet();
                    self.answer()?;
                    continue;
                };
                input
            } else {
                self.inputs.recv().await
            };
            match input {
                Some(Input::Daemon(inbound)) => self.daemon(inbound)?,
                Some(Input::Prompt(call)) => self.prompt(call)?,
                Some(Input::Cancel) => self.cancel(),
                Some(Input::Replaced) => return Err(Stop::Replaced),
                Some(Input::Answered {
                    item,
                    ticket,
                    outcome,
                }) => self.decide(item, ticket, outcome.as_ref()),
                Some(Input::Form {
                    item,
                    ticket,
                    action,
                }) => self.answer_form(item, ticket, action.as_ref()),
                None => return Ok(()),
            }
        }
    }

    fn daemon(&mut self, inbound: Inbound) -> Result<(), Stop> {
        match inbound {
            Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) => {
                let before = self.replicas.root().clone();
                let lines = match &update {
                    Update::Committed { lines } if session_id == before.id() => Some(lines.clone()),
                    _ => None,
                };
                self.replicas.apply(session_id, update)?;
                if let Some(lines) = lines {
                    self.prompts
                        .committed(&lines, &before, self.replicas.root());
                }
                if !self.replicas.root().same(&before) {
                    self.send_updates()?;
                    self.acknowledge();
                    self.sync_requests();
                }
            }
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Reply(reply),
            }) => {
                self.requests.replied(id, &reply);
                self.prompts.replied(id, &reply);
                let again = RequestId::new_v4();
                if let Some(turn_id) = self.prompts.retry(again, self.replicas.root()) {
                    self.send_cancel(again, turn_id);
                }
            }
            Inbound::Message(ServerMessage::Error {
                id: Some(id),
                error,
            }) => {
                self.requests.refused(id, &error);
                self.prompts.refused(id, error.to_string());
            }
            Inbound::Message(message) => tracing::warn!(?message, "an answer nobody waits for"),
            Inbound::Malformed(fault) => {
                tracing::warn!(%fault, "the daemon sent a line that is not a message");
            }
            Inbound::Disconnected(error) => {
                tracing::warn!(?error, "lost the daemon");
                return Err(Failure::Lost.into());
            }
        }
        self.answer()
    }

    /// Submits the editor's text as a Composer Submission, as the TUI does.
    fn prompt(&mut self, PromptCall { text, responder }: PromptCall) -> Result<(), Stop> {
        let id = RequestId::new_v4();
        self.prompts.begin(id, self.replicas.root());
        self.answers.insert(id, responder);
        let action = Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text,
        };
        if !self.send(id, action) {
            self.prompts.refused(id, Failure::Lost.to_string());
        }
        self.answer()
    }

    /// `session/cancel`: stops the root's work, as the TUI's Stop does. It names the latest turn
    /// this thread knows, so a prompt sent just before it, whose turn is not here yet, is stopped
    /// too: the Daemon applies requests in the order they were sent.
    fn cancel(&mut self) {
        let root = self.replicas.root();
        if !self.prompts.is_open() && !running(root) {
            tracing::info!(session = %self.id, "cancel with nothing running");
            return;
        }
        let id = RequestId::new_v4();
        let turn_id = self.prompts.cancelling(id, root);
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
        let root = self.replicas.root();
        let session_id = root.id();
        let turn_ids = self.prompts.acknowledgeable(root);
        if !turn_ids.is_empty() {
            let action = Action::AcknowledgeRestoration {
                session_id,
                turn_ids,
            };
            self.send(RequestId::new_v4(), action);
        }
    }

    /// Asks the editor about each call or set of questions that waits on the user and that it was
    /// not asked about, and withdraws what it was asked about one that no longer waits as it was.
    /// Called after the updates, which share the editor's queue, so it has seen a call before it
    /// is asked.
    fn sync_requests(&mut self) {
        let root = self.replicas.root();
        self.requests.withdraw_settled(root);
        let Some(feed) = self.feed.upgrade() else {
            return;
        };
        for (tool, approval) in self.requests.unasked(root) {
            let (item, ticket) = (tool.id(), Uuid::new_v4());
            let request = convert::approval_request(&self.id, tool, approval);
            let prepared = self.cx.prepare_request(request);
            let handle = prepared.cancellation_handle();
            let feed = feed.clone();
            let sent = prepared.on_receiving_result(async move |response| {
                let outcome = response
                    .inspect_err(|error| tracing::warn!(%error, "the editor's answer failed"))
                    .ok()
                    .map(|response| response.outcome);
                let _ = feed.send(Input::Answered {
                    item,
                    ticket,
                    outcome,
                });
                Ok(())
            });
            match sent {
                Ok(()) => {
                    let kind = Kind::Approval(Box::new(approval.clone()));
                    self.requests.asked(item, ticket, kind, handle);
                }
                Err(error) => tracing::warn!(%error, "could not ask the editor"),
            }
        }
        for (item, request) in self.requests.unasked_questions(self.replicas.root()) {
            match self.forms {
                Forms::Supported => self.ask_form(item, request, &feed),
                Forms::Unsupported => self.leave_or_decline(item, request),
            }
        }
    }

    /// Shows the editor the questions `item` asks as one form.
    fn ask_form(
        &mut self,
        item: ItemId,
        request: ValidatedQuestionRequest,
        feed: &mpsc::UnboundedSender<Input>,
    ) {
        let ticket = Uuid::new_v4();
        let prepared = self
            .cx
            .prepare_request(convert::question_form(&self.id, item, &request));
        let handle = prepared.cancellation_handle();
        let feed = feed.clone();
        let sent = prepared.on_receiving_result(async move |response| {
            let action = response
                .inspect_err(|error| tracing::warn!(%error, "the editor's answer failed"))
                .ok()
                .map(|response| response.action);
            let _ = feed.send(Input::Form {
                item,
                ticket,
                action,
            });
            Ok(())
        });
        match sent {
            Ok(()) => {
                let kind = Kind::Questions(Box::new(request));
                self.requests.asked(item, ticket, kind, handle);
            }
            Err(error) => tracing::warn!(%error, "could not ask the editor"),
        }
    }

    /// An editor with no forms cannot answer. The questions a prompt of this thread waits on are
    /// declined, so that the turn goes on and the model is told. Any other, such as one a TUI's
    /// turn asked and a loaded Session still holds, is left for whoever shows it: declining it
    /// would take the answer from them. Decided once, when the questions are first seen.
    fn leave_or_decline(&mut self, item: ItemId, request: ValidatedQuestionRequest) {
        if self.prompts.is_open() {
            self.send_reply(item, QuestionReply::Declined {});
        }
        self.requests.dealt_with(item, request);
    }

    /// Sends the decision the editor's answer names for the call it was asked about, if the call
    /// still waits as it was asked. A cancelled, failed or unknown answer sends nothing.
    fn decide(&mut self, item: ItemId, ticket: Uuid, outcome: Option<&RequestPermissionOutcome>) {
        let Some(Kind::Approval(approval)) =
            self.requests.answered(self.replicas.root(), item, ticket)
        else {
            tracing::info!(%item, "ignoring an answer to a request that is gone");
            return;
        };
        let Some(decision) = outcome.and_then(|o| convert::approval_decision(o, &approval)) else {
            tracing::info!(%item, "the editor decided nothing");
            return;
        };
        let id = RequestId::new_v4();
        self.requests.deciding(id);
        let action = Action::ToolApproval {
            tool_item_id: item,
            decision,
        };
        if !self.send(id, action) {
            tracing::warn!(session = %self.id, "could not send the decision");
        }
    }

    /// Sends the reply the editor's form answer makes to the questions it was asked, if they
    /// still wait as they were asked. A reply of `None` is a failed answer or an action this
    /// version does not know: it sends nothing, so that a Client that may still answer is not cut
    /// off. A form we withdrew comes back cancelled and finds its request gone, so it is ignored.
    fn answer_form(&mut self, item: ItemId, ticket: Uuid, action: Option<&ElicitationAction>) {
        let Some(Kind::Questions(request)) =
            self.requests.answered(self.replicas.root(), item, ticket)
        else {
            tracing::info!(%item, "ignoring an answer to a request that is gone");
            return;
        };
        match action.and_then(|action| convert::question_reply(action, &request)) {
            Some(reply) => self.send_reply(item, reply),
            None => tracing::info!(%item, "the editor answered nothing"),
        }
    }

    /// Answers the questions `item` asks.
    fn send_reply(&mut self, item: ItemId, reply: QuestionReply) {
        let id = RequestId::new_v4();
        self.requests.deciding(id);
        let response = QuestionResponse {
            id: QuestionId {
                session_id: self.replicas.root().id(),
                tool_item_id: item,
            },
            reply,
        };
        if !self.send(id, Action::QuestionResponse(response)) {
            tracing::warn!(session = %self.id, "could not send the answer");
        }
    }

    /// Sends `action` for the root as request `id`; whether the writer is still there.
    fn send(&self, id: RequestId, action: Action) -> bool {
        let call = ClientCall::Request(RequestParams {
            session_id: self.replicas.root().id(),
            action,
        });
        self.outbox.send(ClientMessage { id, call }).is_ok()
    }

    /// Answers the prompts that have ended. The updates that belong to them were sent by this task
    /// before, so they reach the editor first.
    fn answer(&mut self) -> Result<(), Stop> {
        let replicas = &self.replicas;
        let ended = self
            .prompts
            .settle(replicas.root(), || replicas.subagents_unfinished());
        for (id, answer) in ended {
            if let Some(responder) = self.answers.remove(&id) {
                respond(responder, answer).map_err(|_| Stop::Quiet)?;
            }
        }
        Ok(())
    }

    /// Ends every prompt, open or still on its way, with the reason the thread ended.
    fn fail_prompts(&mut self, reason: &str) {
        for (id, _) in self.prompts.fail_all(reason) {
            if let Some(responder) = self.answers.remove(&id) {
                let _ = responder.respond_with_error(internal(reason));
            }
        }
        self.inputs.close();
        while let Ok(input) = self.inputs.try_recv() {
            if let Input::Prompt(call) = input {
                let _ = call.responder.respond_with_error(internal(reason));
            }
        }
    }

    /// Sends the editor all it lacks of the root, before the call that opened this thread is
    /// answered. Notifications sent before a response reach the editor before it.
    pub(super) fn replay(&mut self) -> Result<(), Error> {
        self.send_updates()
            .map_err(|_| internal("the editor closed its connection"))
    }

    /// Sends the editor what it lacks of the root, unless the editor opened the session again: the
    /// thread that took its place sends from now on.
    fn send_updates(&mut self) -> Result<(), Stop> {
        if self.failure.get().is_some() {
            return Err(Stop::Replaced);
        }
        for update in self.sent.compare(self.replicas.root(), self.prompts.ours()) {
            self.cx
                .send_notification(SessionNotification::new(self.id.clone(), update))
                .map_err(|_| Stop::Quiet)?;
        }
        Ok(())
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

/// Writes what the owner sends to the Daemon, in order, from a thread of its own. It ends when
/// the owner drops its end or a write fails, and the connection closes with it.
fn write_daemon(sending: client::Sending) -> io::Result<std_mpsc::Sender<ClientMessage>> {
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

pub(super) fn invalid_params(message: String) -> Error {
    Error::new(ErrorCode::INVALID_PARAMS, message)
}

pub(super) fn internal(message: &str) -> Error {
    Error::new(ErrorCode::INTERNAL_ERROR, message)
}
