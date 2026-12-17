//! What the tests share: an `Editor` against the agent, and a scripted `Daemon` it connects to.
//! Every wait has a timeout, and nothing touches the real home, socket or Daemon.

use std::collections::VecDeque;
use std::future::Future;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    InitializeRequest, NewSessionRequest, SessionId, SessionNotification, SessionUpdate,
};
use agent_client_protocol::{Agent, Channel, Client, Error};
use chrono::Utc;
use tokio::sync::{mpsc as tokio_mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::acp::agent;
use crate::acp::thread::Threads;
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{Session, UserMessage};
use crate::client::Launcher;
use crate::client::hello::Target;
use crate::protocol::{
    Catalogs, ClientCall, ClientMessage, HelloResult, Incoming, OpenParams, Opened, ServerMessage,
    ServerResult, Snapshot, Update,
};
use crate::session_store::log::LogLine;

/// How long any wait lasts before the test fails.
pub(super) const WAIT: Duration = Duration::from_secs(5);

/// Awaits `future`, failing the test when it takes longer than `WAIT`.
pub(super) async fn within<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Waits until `check` holds, polling.
pub(super) async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    within(what, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

// ---- the scripted Daemon

/// Starts nothing, as a Daemon that cannot come up.
pub(super) struct Silent;

impl Launcher for Silent {
    fn launch(&self) -> io::Result<()> {
        Ok(())
    }
}

/// The scripted Daemon is already listening, so nothing is started.
struct Listening;

impl Launcher for Listening {
    fn launch(&self) -> io::Result<()> {
        Err(io::Error::other("the scripted daemon is always listening"))
    }
}

/// A Daemon on a temporary socket. Each Client that connects is greeted, has its `open` answered
/// with the next Session given to `seat_next` (else an empty root) and is attached; the test then
/// has its end of the connection as a `Conn`.
pub(super) struct Daemon {
    dir: tempfile::TempDir,
    next: Arc<Mutex<VecDeque<Session>>>,
    seated: mpsc::Receiver<Conn>,
    stopped: Arc<AtomicBool>,
}

impl Daemon {
    pub(super) fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("daemon.sock")).unwrap();
        let next: Arc<Mutex<VecDeque<Session>>> = Arc::default();
        let stopped = Arc::new(AtomicBool::new(false));
        let (seat, seated) = mpsc::channel();
        thread::spawn({
            let (next, stopped) = (next.clone(), stopped.clone());
            move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let session = next
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pop_front()
                        .unwrap_or_default();
                    if seat.send(Conn::seat(stream, session)).is_err() {
                        break;
                    }
                }
            }
        });
        Self {
            dir,
            next,
            seated,
            stopped,
        }
    }

    /// Where the agent finds this Daemon, and never starts one.
    pub(super) fn target(&self) -> Target {
        Target {
            socket: self.socket(),
            launcher: Arc::new(Listening),
            patience: WAIT,
        }
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("daemon.sock")
    }

    /// The Session the next Client that opens one is given.
    pub(super) fn seat_next(&self, session: Session) {
        self.next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(session);
    }

    /// Whether no Client has opened a Session that the test has not taken.
    pub(super) fn none_seated(&self) -> bool {
        self.seated.try_recv().is_err()
    }

    /// The connection of the next Client that has been seated.
    pub(super) fn seated(&self) -> Conn {
        self.seated
            .recv_timeout(WAIT)
            .expect("a Client opened a Session")
    }
}

impl Drop for Daemon {
    /// Wakes the thread that waits for Clients, so it ends.
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(self.socket());
    }
}

/// The Daemon's end of one Client's connection, after it opened and attached its Session.
pub(super) struct Conn {
    session: Session,
    /// What the Client asked to open.
    pub(super) opened_with: OpenParams,
    lines: BufReader<UnixStream>,
    stream: UnixStream,
}

impl Conn {
    /// Greets the Client, answers its `open` and `attach` with `session`.
    fn seat(stream: UnixStream, session: Session) -> Self {
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut conn = Self {
            session,
            opened_with: OpenParams {
                start: crate::protocol::OpenStart::New,
                cwd: PathBuf::new(),
                env: Default::default(),
            },
            lines: BufReader::new(stream.try_clone().unwrap()),
            stream,
        };
        let mut read = || {
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            ClientMessage::parse(&line).unwrap_or_else(|fault| panic!("{fault}: {line}"))
        };
        let hello = read();
        conn.send(&ServerMessage::ok(
            hello.id,
            ServerResult::Hello(HelloResult::ours()),
        ));
        let open = read();
        let ClientCall::Open(params) = open.call else {
            panic!("the Client opens after hello");
        };
        conn.opened_with = params;
        conn.send(&ServerMessage::ok(
            open.id,
            ServerResult::Opened(Opened {
                session_id: conn.session.id(),
                origin: crate::session_store::test_origin(),
                catalogs: Box::new(Catalogs::default()),
            }),
        ));
        let attach = read();
        let snapshot = Snapshot {
            seq: 0,
            session: conn.session.clone(),
            live: Vec::new(),
            children: Vec::new(),
        };
        conn.send(&ServerMessage::ok(
            attach.id,
            ServerResult::Snapshot(Box::new(snapshot)),
        ));
        conn
    }

    /// The Session the Client was given, for building what comes next.
    pub(super) fn session(&self) -> &Session {
        &self.session
    }

    pub(super) fn send(&mut self, message: &ServerMessage) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        self.stream.write_all(&line).unwrap();
    }

    /// An update of the root's feed.
    pub(super) fn update(&mut self, update: Update) {
        self.update_of(self.session.id(), update);
    }

    pub(super) fn update_of(&mut self, session_id: Uuid, update: Update) {
        self.send(&ServerMessage::SessionUpdate { session_id, update });
    }

    /// Ends the connection from the Daemon's side.
    pub(super) fn hang_up(&mut self) {
        self.stream.shutdown(std::net::Shutdown::Both).unwrap();
    }

    /// Reads until the Client closes the connection, and returns what it sent meanwhile.
    pub(super) fn until_closed(&mut self) -> Vec<ClientMessage> {
        let mut sent = Vec::new();
        loop {
            let mut line = String::new();
            match self.lines.read_line(&mut line) {
                Ok(0) => return sent,
                Ok(_) => sent.push(ClientMessage::parse(&line).unwrap()),
                Err(error) => panic!("the Client did not close the connection: {error}"),
            }
        }
    }
}

/// The lines a User Turn from another Client takes, numbered from `after`, and the Session they
/// leave.
pub(super) fn submitted(session: &Session, after: u64, text: &str) -> (Session, Vec<LogLine>) {
    let mut draft = SessionDraft::new(session.clone());
    let turn = draft
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
        .unwrap();
    draft
        .apply_decider(|s| s.mark_user_turn_ready(turn))
        .unwrap();
    draft.apply_certain_decider(|s| s.select_ready_user_turns());
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
        .unwrap();
    let events = draft.events().to_vec();
    let last = events.len() - 1;
    let lines = events
        .into_iter()
        .enumerate()
        .map(|(index, event)| LogLine {
            seq: after + 1 + index as u64,
            at: Utc::now(),
            request_id: None,
            event,
            end: index == last,
        })
        .collect();
    (draft.into_parts().0, lines)
}

// ---- the editor

/// What the editor sees, in the order it arrives.
#[derive(Debug)]
pub(super) enum Seen {
    /// The answer to `session/new`.
    Created(SessionId),
    Update(Box<SessionNotification>),
}

/// An editor: an SDK client on one end of `Channel::duplex()`, the agent on the other.
pub(super) struct Editor {
    cx: ConnectionTo<Agent>,
    seen: tokio_mpsc::UnboundedReceiver<Seen>,
    log: tokio_mpsc::UnboundedSender<Seen>,
    hang_up: oneshot::Sender<()>,
    editor: JoinHandle<Result<(), Error>>,
    agent: JoinHandle<Result<(), Error>>,
}

impl Editor {
    pub(super) async fn connect(threads: &Threads) -> Self {
        let (agent_end, editor_end) = Channel::duplex();
        let agent = tokio::spawn(agent::serve(agent_end, threads.clone()));
        let (log, seen) = tokio_mpsc::unbounded_channel();
        let (ready, cx) = oneshot::channel();
        let (hang_up, hung_up) = oneshot::channel::<()>();
        let updates = log.clone();
        let editor = tokio::spawn(
            Client
                .v1()
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        let _ = updates.send(Seen::Update(Box::new(notification)));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .connect_with(editor_end, async move |cx: ConnectionTo<Agent>| {
                    let _ = ready.send(cx);
                    let _ = hung_up.await;
                    Ok(())
                }),
        );
        let cx = within("the editor to connect", cx).await.unwrap();
        let initialize = InitializeRequest::new(ProtocolVersion::V1);
        within("initialize", cx.send_request(initialize).block_task())
            .await
            .unwrap();
        Self {
            cx,
            seen,
            log,
            hang_up,
            editor,
            agent,
        }
    }

    /// `session/new`, which must be answered.
    pub(super) async fn new_session(&self, cwd: &Path) -> SessionId {
        self.try_new_session(NewSessionRequest::new(cwd))
            .await
            .expect("session/new is answered")
    }

    /// `session/new` as a call that may be refused. The answer is logged among the updates, in the
    /// order the editor reads it.
    pub(super) async fn try_new_session(
        &self,
        request: NewSessionRequest,
    ) -> Result<SessionId, Error> {
        let (answer, answered) = oneshot::channel();
        let log = self.log.clone();
        self.cx
            .prepare_request(request)
            .on_receiving_result(move |result| async move {
                if let Ok(response) = &result {
                    let _ = log.send(Seen::Created(response.session_id.clone()));
                }
                let _ = answer.send(result.map(|response| response.session_id));
                Ok(())
            })
            .unwrap();
        within("session/new", answered).await.unwrap()
    }

    /// `session/new` with `params` as they are, which may not be a request at all.
    pub(super) async fn new_session_with(&self, params: serde_json::Value) -> Result<(), Error> {
        let request = agent_client_protocol::UntypedMessage::new("session/new", params)?;
        within("session/new", self.cx.send_request(request).block_task())
            .await
            .map(drop)
    }

    pub(super) async fn next(&mut self) -> Seen {
        within("the editor to be sent something", self.seen.recv())
            .await
            .expect("the editor's log is open")
    }

    /// The next `n` updates, passing over the answers to `session/new`.
    pub(super) async fn updates(&mut self, n: usize) -> Vec<SessionNotification> {
        let mut updates = Vec::new();
        while updates.len() < n {
            if let Seen::Update(notification) = self.next().await {
                updates.push(*notification);
            }
        }
        updates
    }

    /// Hangs up as an editor does when it exits, and returns how the agent's connection ended.
    pub(super) async fn hang_up(self) -> Result<(), Error> {
        let Self {
            hang_up,
            editor,
            agent,
            ..
        } = self;
        drop(hang_up);
        within("the editor to end", editor).await.unwrap().unwrap();
        within("the agent to end", agent).await.unwrap()
    }
}

/// The text of a chunk update.
pub(super) fn chunk_text(update: &SessionUpdate) -> Option<&str> {
    use agent_client_protocol::v1::schema::ContentBlock;
    let (SessionUpdate::UserMessageChunk(chunk)
    | SessionUpdate::AgentMessageChunk(chunk)
    | SessionUpdate::AgentThoughtChunk(chunk)) = update
    else {
        return None;
    };
    match &chunk.content {
        ContentBlock::Text(text) => Some(&text.text),
        _ => None,
    }
}
