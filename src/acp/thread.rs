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

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

use agent_client_protocol::v1::schema::{
    ContentBlock, NewSessionRequest, NewSessionResponse, PromptRequest, PromptResponse, SessionId,
    SessionNotification, StopReason,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error, ErrorCode};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::prompt::{Answer, Prompts, running};
pub(super) use super::replicas::{Failure, Replicas};
use super::sent::Sent;
use crate::agent::protocol::{Action, RequestId};
use crate::agent::types::TurnId;
use crate::client::hello::{Standing, Target};
use crate::client::{self, ConnectError, Inbound, Receiving, Seated};
use crate::identity::Same;
use crate::project::ClientEnv;
use crate::protocol::{
    ClientCall, ClientMessage, OpenParams, OpenStart, RequestParams, ServerMessage, ServerResult,
    Update,
};

/// How long a stopped prompt waits for the reason the Daemon gives right after: an error is sent
/// in the commit that follows the one that interrupted the turn.
const REASON_GRACE: Duration = Duration::from_millis(300);

/// What the owner of a thread is told.
enum Input {
    Daemon(Inbound),
    Prompt(PromptCall),
    Cancel,
}

/// A `session/prompt`: its text, and where the answer goes.
struct PromptCall {
    text: String,
    responder: Responder<PromptResponse>,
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
    inputs: mpsc::UnboundedSender<Input>,
}

impl Thread {
    /// Why the thread ended, once it has.
    pub(super) fn failure(&self) -> Option<&str> {
        self.failure.get().map(String::as_str)
    }

    /// `session/prompt`: the owner answers `responder` once the prompt has ended. A thread that
    /// has ended answers at once, with why.
    fn prompt(&self, text: String, responder: Responder<PromptResponse>) -> Result<(), Error> {
        if let Some(reason) = self.failure() {
            return responder.respond_with_error(internal(reason));
        }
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
    fn cancel(&self) {
        if let Some(reason) = self.failure() {
            tracing::info!(reason, "cancel for a thread that has ended");
        } else if self.inputs.send(Input::Cancel).is_err() {
            tracing::info!("cancel for a thread that has ended");
        }
    }
}

/// The task that owns one thread's state.
struct Owner {
    id: SessionId,
    cx: ConnectionTo<Client>,
    /// Calls for the Daemon, written in order by a thread of its own so that the owner never waits
    /// on the socket. Dropping it ends that thread and closes the connection, which releases the
    /// read of the Daemon.
    outbox: std_mpsc::Sender<ClientMessage>,
    inputs: mpsc::UnboundedReceiver<Input>,
    replicas: Replicas,
    sent: Sent,
    prompts: Prompts,
    /// The editor's open `session/prompt` calls, by the request that submitted each.
    answers: HashMap<RequestId, Responder<PromptResponse>>,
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
            let reason = failure.to_string();
            let _ = self.failure.set(reason.clone());
            self.fail_prompts(&reason);
        }
        Ok(())
    }

    async fn follow(&mut self) -> Result<(), Stop> {
        self.send_updates()?;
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
                }
            }
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Reply(reply),
            }) => {
                self.prompts.replied(id, &reply);
                let again = RequestId::new_v4();
                if let Some(turn_id) = self.prompts.retry(again, self.replicas.root()) {
                    self.send_cancel(again, turn_id);
                }
            }
            Inbound::Message(ServerMessage::Error {
                id: Some(id),
                error,
            }) => self.prompts.refused(id, error.to_string()),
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

    /// Sends the editor what it lacks of the root.
    fn send_updates(&mut self) -> Result<(), Stop> {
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
    pub(super) fn get(&self, id: &SessionId) -> Option<Thread> {
        self.open().get(id).cloned()
    }

    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Thread>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `session/prompt`: sends the text to the thread's root. The thread answers `responder`
    /// when the prompt has ended.
    pub(super) fn prompt(
        &self,
        request: PromptRequest,
        responder: Responder<PromptResponse>,
    ) -> Result<(), Error> {
        let Some(thread) = self.get(&request.session_id) else {
            let message = format!("unknown session {}", request.session_id);
            return responder.respond_with_error(invalid_params(message));
        };
        match prompt_text(&request.prompt) {
            Ok(text) => thread.prompt(text, responder),
            Err(error) => responder.respond_with_error(error),
        }
    }

    /// `session/cancel`: stops what the thread's root is running. A thread that is unknown, has
    /// ended or has nothing running is only logged: a notification has no answer.
    pub(super) fn cancel(&self, id: &SessionId) {
        match self.get(id) {
            Some(thread) => thread.cancel(),
            None => tracing::info!(session = %id, "cancel for an unknown session"),
        }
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
    read_daemon(receiving, feed.clone()).map_err(Error::into_internal_error)?;
    let outbox = write_daemon(sending).map_err(Error::into_internal_error)?;
    let failure = Arc::new(OnceLock::new());
    let replicas = Replicas::new(*snapshot);
    let owner = Owner {
        id: SessionId::new(replicas.root().id().to_string()),
        cx,
        outbox,
        inputs,
        sent: Sent::new(opened.origin.workspace_root().to_path_buf()),
        replicas,
        prompts: Prompts::default(),
        answers: HashMap::new(),
        failure: failure.clone(),
    };
    let thread = Thread {
        failure,
        inputs: feed,
    };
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

/// The text of a prompt's blocks, one after the other: an editor that splits a sentence around a
/// mention puts the spaces in the text. Any other block is refused. The full mapping replaces this.
fn prompt_text(blocks: &[ContentBlock]) -> Result<String, Error> {
    blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => Ok(text.text.as_str()),
            _ => Err(invalid_params("only text content is supported".into())),
        })
        .collect()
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

fn internal(message: &str) -> Error {
    Error::new(ErrorCode::INTERNAL_ERROR, message)
}
