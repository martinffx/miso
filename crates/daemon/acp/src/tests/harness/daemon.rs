//! The scripted Daemon. Each Client that connects is greeted and asked what it wants: `sessions`
//! is answered with what the test listed, an `open` with the Session the test stored or queued
//! (an unknown stored one is refused), and an `attach` with its Snapshot, then each `turns` call
//! with the turns of the Session it names, as many to a reply as a Daemon gives. A Client that
//! attached is then the test's, as a `Conn`. The test can have it turn Clients away, as while it
//! restarts, or refuse the starts an older Daemon does not know.

use miso_client::test_build_id;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use uuid::Uuid;

use super::WAIT;
use miso_client::Launcher;
use miso_client::Target;
use miso_client::{
    AttachParams, Catalogs, ClientCall, ClientMessage, HelloResult, Incoming, ListedSubagent,
    OpenParams, OpenStart, Opened, RpcError, ServerError, ServerMessage, ServerResult,
    SessionEntry, Snapshot, TurnRange, TurnsParams, Update, turns_reply, without_turns,
};
use miso_core::config::ProviderId;
use miso_core::credentials::CredentialStatus;
use miso_core::project::SessionOrigin;
use miso_core::protocol::{Action, Outcome, ProviderStatus, Reply, RequestId};
use miso_core::provider::types::ProviderPause;
use miso_core::session_log::Seq;
use miso_core::types::{ContextBreakdown, LiveChange, Session, TurnId};

/// Starts nothing, as a Daemon that cannot come up.
pub(crate) struct Silent;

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

/// A Subagent's Session as the Daemon answers with it, its last line and its live state.
#[derive(Clone)]
pub(crate) struct HeldChild {
    pub(crate) session_id: Uuid,
    pub(crate) seq: Seq,
    pub(crate) session: Session,
    pub(crate) live: Vec<LiveChange>,
    pub(crate) provider_pause: Option<ProviderPause>,
    pub(crate) context_breakdown: Option<Arc<ContextBreakdown>>,
}

impl HeldChild {
    fn into_session(self) -> Session {
        Snapshot {
            seq: self.seq,
            session: self.session,
            live: self.live,
            context_breakdown: self.context_breakdown,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: self.provider_pause,
        }
        .into_session()
    }
}

/// Whether the Client has more turns to ask for after `reply`.
fn more_before(reply: &ServerMessage) -> bool {
    matches!(
        reply,
        ServerMessage::Result { result: ServerResult::Turns(turns), .. } if turns.more_before
    )
}

/// A Session the Daemon stores, with the Subagents its Snapshot lists.
#[derive(Clone)]
pub(crate) struct Stored {
    pub(crate) session: Session,
    pub(crate) children: Vec<HeldChild>,
}

/// What the Daemon holds, which the test sets and the connections read.
struct State {
    /// What every Session it opens says of its root, and the catalogs it carries.
    origin: SessionOrigin,
    catalogs: Catalogs,
    /// The Sessions a new or continued `open` is given, in turn; else an empty root.
    next: Mutex<VecDeque<Session>>,
    /// What a `resume` opens: any other id is refused as not found.
    stored: Mutex<Vec<Stored>>,
    sessions: Mutex<Result<Vec<SessionEntry>, RpcError>>,
    /// Every call but `hello`, in the order they arrived.
    asked: Mutex<Vec<ClientCall>>,
    /// The live state every Snapshot carries, which a Session's own serde skips.
    live: Mutex<Vec<LiveChange>>,
    /// Whether the test answers the Subagents' `turns` calls itself.
    holding_subagents: AtomicBool,
    /// Whether a Client that connects is dropped at once, as while the Daemon restarts.
    away: AtomicBool,
    /// How many Clients were dropped so.
    turned_away: AtomicUsize,
    /// Whether the user stops it as the next Client connects, which hears that and nothing else.
    stops: AtomicBool,
    /// What an `open` of an empty Session is refused with, if it is.
    refuses_empty: Mutex<Option<RpcError>>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A Daemon on a temporary socket. A Client that opens and attaches a Session is handed to the
/// test as a `Conn`.
pub(crate) struct Daemon {
    dir: tempfile::TempDir,
    state: Arc<State>,
    seated: mpsc::Receiver<Conn>,
    stopped: Arc<AtomicBool>,
}

impl Daemon {
    pub(crate) fn start() -> Self {
        Self::serving(miso_session::test_origin(), Catalogs::default())
    }

    /// A Daemon whose Sessions have Workspace Root `origin` and carry `catalogs`.
    pub(crate) fn serving(origin: SessionOrigin, catalogs: Catalogs) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("daemon.sock")).unwrap();
        let state = Arc::new(State {
            origin,
            catalogs,
            next: Mutex::default(),
            stored: Mutex::default(),
            sessions: Mutex::new(Ok(Vec::new())),
            asked: Mutex::default(),
            live: Mutex::default(),
            holding_subagents: AtomicBool::new(false),
            away: AtomicBool::new(false),
            turned_away: AtomicUsize::new(0),
            stops: AtomicBool::new(false),
            refuses_empty: Mutex::default(),
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let (seat, seated) = mpsc::channel();
        thread::spawn({
            let (state, stopped) = (state.clone(), stopped.clone());
            move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    if state.away.load(Ordering::SeqCst) {
                        state.turned_away.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    let (state, seat) = (state.clone(), seat.clone());
                    thread::spawn(move || {
                        if let Some(conn) = Conn::seat(stream, &state) {
                            let _ = seat.send(conn);
                        }
                    });
                }
            }
        });
        Self {
            dir,
            state,
            seated,
            stopped,
        }
    }

    /// A Daemon that stores `stored`.
    pub(crate) fn storing(stored: Vec<Stored>) -> Self {
        let daemon = Self::start();
        *held(&daemon.state.stored) = stored;
        daemon
    }

    /// This Daemon, which leaves each `turns` call for a Subagent for the test to answer.
    pub(crate) fn holding_subagents(self) -> Self {
        self.state.holding_subagents.store(true, Ordering::SeqCst);
        self
    }

    /// Stores `stored` from now on, as what a later `resume` opens.
    pub(crate) fn store(&self, stored: Vec<Stored>) {
        *held(&self.state.stored) = stored;
    }

    /// This Daemon, which also stores `stored`.
    pub(crate) fn and_storing(self, stored: Vec<Stored>) -> Self {
        *held(&self.state.stored) = stored;
        self
    }

    /// This Daemon, whose Snapshots also carry `live`: the state of a Session that is already live.
    pub(crate) fn showing(self, live: Vec<LiveChange>) -> Self {
        self.show(live);
        self
    }

    /// Its Snapshots carry `live` from now on.
    pub(crate) fn show(&self, live: Vec<LiveChange>) {
        *held(&self.state.live) = live;
    }

    /// Whether Clients that connect from now on are dropped.
    pub(crate) fn away(&self, away: bool) {
        self.state.away.store(away, Ordering::SeqCst);
    }

    /// How many Clients were dropped while it was away.
    pub(crate) fn turned_away(&self) -> usize {
        self.state.turned_away.load(Ordering::SeqCst)
    }

    /// The user stops it as the next Client connects (`miso stop`).
    pub(crate) fn stops_at_the_next_client(&self) {
        self.state.stops.store(true, Ordering::SeqCst);
    }

    /// It predates the start that reopens an empty Session.
    pub(crate) fn older(&self) {
        self.refuse_empty(RpcError::InvalidParams("no such start".into()));
    }

    /// It refuses to reopen an empty Session with `error`.
    pub(crate) fn refuse_empty(&self, error: RpcError) {
        *held(&self.state.refuses_empty) = Some(error);
    }

    /// A Daemon that lists `entries`.
    pub(crate) fn listing(entries: Vec<SessionEntry>) -> Self {
        Self::answering_sessions(Ok(entries))
    }

    /// A Daemon that answers `sessions` with `answer`.
    pub(crate) fn answering_sessions(answer: Result<Vec<SessionEntry>, RpcError>) -> Self {
        let daemon = Self::start();
        *held(&daemon.state.sessions) = answer;
        daemon
    }

    /// Where the agent finds this Daemon, and never starts one.
    pub(crate) fn target(&self) -> Target {
        Target {
            socket: self.socket(),
            launcher: Arc::new(Listening),
            patience: WAIT,
            version: test_build_id(),
        }
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("daemon.sock")
    }

    /// The Session the next Client that opens a new one is given.
    pub(crate) fn seat_next(&self, session: Session) {
        held(&self.state.next).push_back(session);
    }

    /// Every call the Daemon was asked, `hello` aside, in order.
    pub(crate) fn asked(&self) -> Vec<ClientCall> {
        held(&self.state.asked).clone()
    }

    /// Whether no Client has opened a Session that the test has not taken.
    pub(crate) fn none_seated(&self) -> bool {
        self.seated.try_recv().is_err()
    }

    /// The connection of the next Client that has been seated.
    pub(crate) fn seated(&self) -> Conn {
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
///
/// The thread reads which providers are signed in with a `/config` submission when it opens. The
/// `Conn` answers it as it reads the thread's calls, so a test sees only the calls it is about,
/// unless it asks for the read itself (`config_read`).
pub(crate) struct Conn {
    session: Session,
    /// What the Daemon says of every Session it opens.
    origin: SessionOrigin,
    catalogs: Catalogs,
    live: Vec<LiveChange>,
    /// What the Client asked to open.
    pub(crate) opened_with: OpenParams,
    lines: BufReader<UnixStream>,
    /// Calls read while the Subagents were served, which the test has not read.
    unread: VecDeque<String>,
    stream: UnixStream,
    /// What a `/config` is answered with.
    statuses: Vec<ProviderStatus>,
    /// How many `/config` submissions were answered on the way to the calls the test read.
    config_reads: Arc<AtomicUsize>,
}

/// Whether `call` is the `/config` submission with which a thread reads the provider statuses.
fn is_config_read(call: &ClientMessage) -> bool {
    matches!(
        &call.call,
        ClientCall::Request(request)
            if matches!(&request.action, Action::SubmitComposer { text, .. } if text == "/config")
    )
}

/// The reply to a `/config` that lists `statuses`.
fn config_reply(id: RequestId, statuses: &[ProviderStatus]) -> ServerMessage {
    let reply = Reply::Accepted {
        seqs: 1..=1,
        outcome: Some(Outcome::Config(statuses.to_vec())),
    };
    ServerMessage::ok(id, ServerResult::Reply(reply))
}

impl Conn {
    /// Greets the Client and answers what it asks until it attaches; `None` if it leaves first,
    /// as a Client that only listed does.
    fn seat(stream: UnixStream, state: &State) -> Option<Self> {
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let mut conn = Self {
            session: Session::default(),
            origin: state.origin.clone(),
            catalogs: state.catalogs.clone(),
            live: held(&state.live).clone(),
            opened_with: OpenParams {
                start: OpenStart::New,
                cwd: PathBuf::new(),
                env: Default::default(),
            },
            lines: BufReader::new(stream.try_clone().unwrap()),
            unread: VecDeque::new(),
            stream,
            statuses: vec![ProviderStatus {
                kind: state.catalogs.model.provider(),
                status: CredentialStatus::Available,
                current: true,
            }],
            config_reads: Arc::default(),
        };
        let mut children = Vec::new();
        loop {
            let mut line = String::new();
            if conn.lines.read_line(&mut line).unwrap_or(0) == 0 {
                return None;
            }
            let ClientMessage { id, call } =
                ClientMessage::parse(&line).unwrap_or_else(|fault| panic!("{fault}: {line}"));
            if !matches!(call, ClientCall::Hello(_)) {
                held(&state.asked).push(call.clone());
            }
            if state.stops.swap(false, Ordering::SeqCst) {
                conn.send(&ServerMessage::DaemonStopped);
                return None;
            }
            let answer = match call {
                ClientCall::Hello(_) => Ok(ServerResult::Hello(HelloResult::ours(test_build_id()))),
                ClientCall::Sessions(_) => {
                    held(&state.sessions).clone().map(ServerResult::Sessions)
                }
                ClientCall::Open(OpenParams {
                    start: OpenStart::Empty { .. },
                    ..
                }) if held(&state.refuses_empty).is_some() => {
                    Err(held(&state.refuses_empty).clone().expect("checked"))
                }
                ClientCall::Open(params) => match state.open(&params.start) {
                    Some(stored) => {
                        conn.session = stored.session;
                        children = stored.children;
                        conn.opened_with = params;
                        Ok(ServerResult::Opened(Opened {
                            session_id: conn.session.id(),
                            origin: state.origin.clone(),
                            catalogs: Box::new(state.catalogs.clone()),
                        }))
                    }
                    None => Err(RpcError::Server(ServerError::NotFound {
                        message: format!("session {:?} not found in project test", params.start),
                    })),
                },
                ClientCall::Attach(_) => {
                    let listed = children
                        .iter()
                        .map(|child| ListedSubagent::of(&child.session).expect("a Subagent"))
                        .collect();
                    let snapshot = Snapshot {
                        seq: 0,
                        session: conn.session.clone(),
                        live: held(&state.live).clone(),
                        context_breakdown: None,
                        subagents: listed,
                        mcp: None,
                        project_servers: None,
                        sandbox: None,
                        provider_pause: None,
                    };
                    conn.answer_attach(id, snapshot)?;
                    if !state.holding_subagents.load(Ordering::SeqCst) {
                        conn.serve_subagents(state, std::mem::take(&mut children))?;
                    }
                    return Some(conn);
                }
                _ => Err(RpcError::MethodNotFound("not scripted".into())),
            };
            conn.send(&match answer {
                Ok(result) => ServerMessage::ok(id, result),
                Err(error) => ServerMessage::error(Some(id), error),
            });
        }
    }

    /// Answers the `attach` call `id` with `snapshot`, and then the `turns` call for the root with
    /// its turns. Any other call that comes meanwhile is kept for the test to read. `None` if the
    /// Client leaves.
    pub(crate) fn answer_attach(&mut self, id: RequestId, snapshot: Snapshot) -> Option<()> {
        let (seq, root) = (snapshot.seq, snapshot.clone().into_session());
        self.send(&ServerMessage::ok(
            id,
            ServerResult::Snapshot(Box::new(without_turns(snapshot))),
        ));
        let mut others = Vec::new();
        loop {
            let (id, params, before) = self.take_turns(|of| of == root.id())?;
            others.extend(before);
            let reply = turns_reply(id, &params, seq, &root);
            self.send(&reply);
            if !more_before(&reply) {
                break;
            }
        }
        self.unread.extend(others);
        Some(())
    }

    /// Reads calls until a `turns` call for a Session `wanted` takes, with the lines that came
    /// before it.
    fn take_turns(
        &mut self,
        wanted: impl Fn(Uuid) -> bool,
    ) -> Option<(RequestId, TurnsParams, Vec<String>)> {
        let mut before = Vec::new();
        loop {
            let mut line = self.unread.pop_front().unwrap_or_default();
            if line.is_empty() {
                let read = match tokio::runtime::Handle::try_current() {
                    Ok(_) => tokio::task::block_in_place(|| self.lines.read_line(&mut line)),
                    Err(_) => self.lines.read_line(&mut line),
                };
                if read.unwrap_or(0) == 0 {
                    return None;
                }
            }
            let ClientMessage { id, call } =
                ClientMessage::parse(&line).unwrap_or_else(|fault| panic!("{fault}: {line}"));
            match call {
                ClientCall::Turns(params) if wanted(params.session_id) => {
                    return Some((id, params, before));
                }
                _ => before.push(line),
            }
        }
    }

    /// Answers the `turns` call for each of `children`, in whatever order the Client asks. `None`
    /// if the Client leaves.
    fn serve_subagents(&mut self, state: &State, mut children: Vec<HeldChild>) -> Option<()> {
        while !children.is_empty() {
            let (id, params, before) =
                self.take_turns(|of| children.iter().any(|child| child.session_id == of))?;
            held(&state.asked).push(ClientCall::Turns(params));
            let index = children
                .iter()
                .position(|child| child.session_id == params.session_id)
                .expect("the Client asks for a Subagent it was listed");
            let child = children.remove(index);
            self.answer_subagent(id, child);
            self.unread.extend(before);
        }
        Some(())
    }

    /// The Session the Client was given, for building what comes next.
    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    pub(crate) fn send(&mut self, message: &ServerMessage) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        self.stream.write_all(&line).unwrap();
    }

    /// `line` as it is, which may not be a message at all.
    pub(crate) fn send_line(&mut self, line: &str) {
        self.stream.write_all(line.as_bytes()).unwrap();
        self.stream.write_all(b"\n").unwrap();
    }

    /// An update of the root's feed.
    pub(crate) fn update(&mut self, update: Update) {
        self.update_of(self.session.id(), update);
    }

    pub(crate) fn update_of(&mut self, session_id: Uuid, update: Update) {
        self.send(&ServerMessage::SessionUpdate { session_id, update });
    }

    /// The next call the Client sends, which the Daemon has to answer, not counting the `/config`
    /// reads, which are answered on the way. It waits on the socket, so the test must run on the
    /// multi-thread runtime, where the agent goes on meanwhile.
    pub(crate) fn next_call(&mut self) -> ClientMessage {
        loop {
            let call = self.next_raw();
            if !is_config_read(&call) {
                return call;
            }
            self.config_reads.fetch_add(1, Ordering::SeqCst);
            self.send(&config_reply(call.id, &self.statuses.clone()));
        }
    }

    fn next_raw(&mut self) -> ClientMessage {
        let mut line = self.unread.pop_front().unwrap_or_default();
        if line.is_empty() {
            tokio::task::block_in_place(|| self.lines.read_line(&mut line))
                .expect("the Client sent a call");
        }
        ClientMessage::parse(&line).unwrap_or_else(|fault| panic!("{fault}: {line}"))
    }

    /// Signs in exactly `kinds`, which the next `/config` read says. The first is the Session's
    /// own provider.
    pub(crate) fn sign_in(&mut self, providers: &[&str]) {
        self.statuses = providers
            .iter()
            .enumerate()
            .map(|(index, provider)| ProviderStatus {
                kind: ProviderId::new(provider).expect("a provider name"),
                status: CredentialStatus::Available,
                current: index == 0,
            })
            .collect();
    }

    /// Reads the next call, which must be the thread's `/config` read, and answers it.
    pub(crate) fn serve_config_read(&mut self) {
        let call = self.next_raw();
        assert!(is_config_read(&call), "the Client reads the providers");
        self.send(&config_reply(call.id, &self.statuses.clone()));
    }

    /// Reads the next call, which must be the thread's `/config` read, and refuses it.
    pub(crate) fn refuse_config_read(&mut self) {
        let call = self.next_raw();
        assert!(is_config_read(&call), "the Client reads the providers");
        let reason = miso_core::protocol::Rejection::ProviderUnavailable;
        self.reply(call.id, Reply::Rejected { reason });
    }

    /// Reads the next call, which must be the thread's `/config` read, and leaves it unanswered:
    /// the Daemon stopped as it was asked. Returns the request id nothing answers.
    pub(crate) fn unanswered_config_read(&mut self) -> RequestId {
        let call = self.next_raw();
        assert!(is_config_read(&call), "the Client reads the providers");
        call.id
    }

    /// How many `/config` reads were answered while the test read other calls.
    pub(crate) fn config_reads(&self) -> usize {
        self.config_reads.load(Ordering::SeqCst)
    }

    /// Reads the next call, which must be an `attach` of the root, and answers it with `snapshot`,
    /// then each `turns` call the Client sends for a Subagent the Snapshot listed, with its
    /// Session from `loaded`. A listed Subagent with no Session in `loaded` is refused `NotFound`.
    pub(crate) fn serve_attach_loaded(&mut self, snapshot: Snapshot, loaded: Vec<HeldChild>) {
        let listed: Vec<Uuid> = snapshot
            .subagents
            .iter()
            .map(|listed| listed.session_id)
            .collect();
        self.serve_attach(snapshot);
        for _ in &listed {
            let (id, subagent_id) = self.next_subagent();
            assert!(listed.contains(&subagent_id));
            match loaded.iter().find(|child| child.session_id == subagent_id) {
                Some(child) => self.answer_subagent(id, child.clone()),
                None => self.refuse(
                    id,
                    RpcError::Server(ServerError::NotFound {
                        message: "no log for the Subagent".into(),
                    }),
                ),
            }
        }
    }

    /// Fails if the Client sends a call within a moment.
    pub(crate) fn nothing_sent(&mut self) {
        assert!(self.unread.is_empty(), "the Client sent {:?}", self.unread);
        let moment = Duration::from_millis(100);
        self.stream.set_read_timeout(Some(moment)).unwrap();
        let mut line = String::new();
        let read = tokio::task::block_in_place(|| self.lines.read_line(&mut line));
        self.stream.set_read_timeout(Some(WAIT)).unwrap();
        assert!(read.is_err() && line.is_empty(), "the Client sent {line}");
    }

    /// The next call, which must ask for a Subagent, as its Request Id and the Subagent's id.
    pub(crate) fn next_subagent(&mut self) -> (RequestId, Uuid) {
        let ClientMessage { id, call } = self.next_call();
        let ClientCall::Turns(params) = call else {
            panic!("the Client asks for a Subagent: {call:?}");
        };
        assert_ne!(params.session_id, self.session.id());
        (id, params.session_id)
    }

    pub(crate) fn answer_subagent(&mut self, id: RequestId, child: HeldChild) {
        let params = TurnsParams {
            session_id: child.session_id,
            range: TurnRange::Last {
                n: std::num::NonZeroUsize::MAX,
            },
        };
        let seq = child.seq;
        self.send(&turns_reply(id, &params, seq, &child.into_session()));
    }

    /// Reads the next call, which must be an `attach` of the root, and answers it with `snapshot`.
    pub(crate) fn serve_attach(&mut self, snapshot: Snapshot) {
        let ClientMessage { id, call } = self.next_call();
        assert_eq!(
            call,
            ClientCall::Attach(AttachParams {
                plan_reviews: false,
                session_id: self.session.id()
            })
        );
        self.answer_attach(id, snapshot)
            .expect("the Client asks for the root's turns");
    }

    /// Reads the next call, which must be an `open` that resumes the root, and answers it.
    pub(crate) fn serve_open(&mut self) {
        let ClientMessage { id, call } = self.next_call();
        let ClientCall::Open(open) = call else {
            panic!("the Client opens the session again");
        };
        assert_eq!(
            open.start,
            OpenStart::Resume {
                id: self.session.id()
            }
        );
        let opened = Opened {
            session_id: self.session.id(),
            origin: miso_session::test_origin(),
            catalogs: Box::default(),
        };
        self.send(&ServerMessage::ok(id, ServerResult::Opened(opened)));
    }

    /// Reads the next two calls, which must be an `open` and the `attach` of what it opened, and
    /// answers them with `session`: a Client that moves to another Session on its connection, as
    /// the thread does once it has asked about Directory Trust. Returns what it asked to open.
    pub(crate) fn serve_reopen(&mut self, session: Session) -> OpenParams {
        let ClientMessage { id, call } = self.next_call();
        let ClientCall::Open(open) = call else {
            panic!("the Client opens a session");
        };
        let opened = Opened {
            session_id: session.id(),
            origin: self.origin.clone(),
            catalogs: Box::new(self.catalogs.clone()),
        };
        self.send(&ServerMessage::ok(id, ServerResult::Opened(opened)));
        self.session = session;
        let snapshot = Snapshot {
            seq: 0,
            session: self.session.clone(),
            live: self.live.clone(),
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        };
        self.serve_attach(snapshot);
        open
    }

    /// Hands every call the Client sends from now on to the returned receiver, from a thread of
    /// its own, so that a test that has to answer as the Daemon would can take them as they come
    /// and never waits on the socket. The thread ends when the Client closes the connection.
    pub(crate) fn calls(&mut self) -> mpsc::Receiver<ClientMessage> {
        assert!(self.unread.is_empty(), "read the calls already sent first");
        let spare = BufReader::new(self.stream.try_clone().unwrap());
        let mut lines = std::mem::replace(&mut self.lines, spare);
        let (mut stream, statuses) = (self.stream.try_clone().unwrap(), self.statuses.clone());
        let (calls, received) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            loop {
                match lines.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let call = ClientMessage::parse(&line)
                            .unwrap_or_else(|fault| panic!("{fault}: {line}"));
                        line.clear();
                        if is_config_read(&call) {
                            let mut reply =
                                serde_json::to_vec(&config_reply(call.id, &statuses)).unwrap();
                            reply.push(b'\n');
                            let _ = stream.write_all(&reply);
                        } else if calls.send(call).is_err() {
                            break;
                        }
                    }
                    // The socket's read timeout: a Client that has nothing to say yet.
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
        });
        received
    }

    /// The next call, which must be a request, as its Request Id and the Action it asks for.
    pub(crate) fn next_request(&mut self) -> (RequestId, Action) {
        let ClientMessage {
            id,
            call: ClientCall::Request(request),
        } = self.next_call()
        else {
            panic!("the Client sends a request");
        };
        assert_eq!(request.session_id, self.session.id());
        (id, request.action)
    }

    /// The next call, which must be a request, as the Session it is addressed to, its Request Id
    /// and the Action it asks for: a Subagent's decision is addressed to the Subagent.
    pub(crate) fn next_request_to(&mut self) -> (Uuid, RequestId, Action) {
        let ClientMessage {
            id,
            call: ClientCall::Request(request),
        } = self.next_call()
        else {
            panic!("the Client sends a request");
        };
        (request.session_id, id, request.action)
    }

    /// The next call, which must be a request, as its Request Id and the text it submits.
    pub(crate) fn next_prompt(&mut self) -> (RequestId, String) {
        let ClientMessage {
            id,
            call: ClientCall::Request(request),
        } = self.next_call()
        else {
            panic!("the Client sends a request");
        };
        assert_eq!(request.session_id, self.session.id());
        let Action::SubmitComposer { text, .. } = request.action else {
            panic!("the Client submits the Composer");
        };
        (id, text)
    }

    /// The next call, which must be a Cancel, as its Request Id and the turn it names.
    pub(crate) fn next_cancel(&mut self) -> (RequestId, TurnId) {
        let ClientMessage {
            id,
            call: ClientCall::Request(request),
        } = self.next_call()
        else {
            panic!("the Client sends a request");
        };
        let Action::Cancel { turn_id } = request.action else {
            panic!("the Client cancels");
        };
        (id, turn_id)
    }

    /// The next call, which must acknowledge restorations, as the turns it names.
    pub(crate) fn next_acknowledgement(&mut self) -> Vec<TurnId> {
        let ClientCall::Request(request) = self.next_call().call else {
            panic!("the Client sends a request");
        };
        let Action::AcknowledgeRestoration { turn_ids, .. } = request.action else {
            panic!("the Client acknowledges restorations");
        };
        turn_ids
    }

    pub(crate) fn reply(&mut self, id: RequestId, reply: Reply) {
        self.send(&ServerMessage::ok(id, ServerResult::Reply(reply)));
    }

    /// Refuses call `id`.
    pub(crate) fn refuse(&mut self, id: RequestId, error: RpcError) {
        self.send(&ServerMessage::error(Some(id), error));
    }

    /// Another Client's message `text` is taken up by the root, which the editor is told.
    pub(crate) fn tell(&mut self, text: &str) {
        let updates = super::Script::new(&self.session).commit(None, |draft| {
            super::script::take_up(draft, text);
        });
        self.feed(updates);
    }

    /// Sends `updates` of the root's feed in order.
    pub(crate) fn feed(&mut self, updates: Vec<Update>) {
        for update in updates {
            self.update(update);
        }
    }

    /// Ends the connection from the Daemon's side.
    pub(crate) fn hang_up(&mut self) {
        self.stream.shutdown(std::net::Shutdown::Both).unwrap();
    }

    /// The socket itself, for a test that closes it as a Daemon that is stopping does: the notice
    /// goes first, and the read end of the Client's connection ends while its write end stays.
    pub(crate) fn handle(&self) -> UnixStream {
        self.stream.try_clone().unwrap()
    }

    /// Reads until the Client closes the connection, and returns what it sent meanwhile.
    pub(crate) fn until_closed(&mut self) -> Vec<ClientMessage> {
        let mut sent = Vec::new();
        loop {
            let mut line = String::new();
            match self.lines.read_line(&mut line) {
                Ok(0) => return sent,
                Ok(_) => {
                    let call = ClientMessage::parse(&line).unwrap();
                    if !is_config_read(&call) {
                        sent.push(call);
                    }
                }
                Err(error) => panic!("the Client did not close the connection: {error}"),
            }
        }
    }
}

impl State {
    /// What an `open` of `start` gives: the stored Session a `resume` names, else the next one
    /// queued (an empty root when none is) for a new or continued one. An empty start takes the
    /// stored Session of its id, else an empty root under it.
    fn open(&self, start: &OpenStart) -> Option<Stored> {
        match start {
            OpenStart::Resume { id } => held(&self.stored)
                .iter()
                .find(|stored| stored.session.id() == *id)
                .cloned(),
            OpenStart::Empty { id } => Some(
                held(&self.stored)
                    .iter()
                    .find(|stored| stored.session.id() == *id)
                    .cloned()
                    .unwrap_or_else(|| Stored {
                        session: Session::empty_root(*id),
                        children: Vec::new(),
                    }),
            ),
            OpenStart::New | OpenStart::Continue => Some(Stored {
                session: held(&self.next).pop_front().unwrap_or_default(),
                children: Vec::new(),
            }),
        }
    }
}
