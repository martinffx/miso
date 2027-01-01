//! The smallest scripted Daemon a run needs: it greets the Client, hands it one Session, then does
//! what the test says. Every wait has a deadline.

use std::io::{self, BufRead, BufReader, Write};
use std::ops::RangeInclusive;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use miso_client::{
    AttachParams, Client, ClientCall, ClientMessage, HelloResult, Incoming, Launcher,
    ListedSubagent, OpenParams, OpenStart, Opened, Patience, RpcError, ServerMessage, ServerResult,
    Snapshot, Target, TurnRange, TurnsParams, Update, feed_commit, test_build_id, turns_reply,
    without_turns,
};
use miso_core::project::SessionOrigin;
use miso_core::protocol::{Action, AgentError, Decision, Outcome, Reply, RequestId};
use miso_core::session_log::{LogLine, Seq};
use miso_core::tool::{
    ApprovalRequest, ApprovalSubject, GateRequest, ToolError, ToolOutput, ToolResult,
};
use miso_core::types::event::{SessionDraft, SessionEvent};
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, InterruptCause, ItemId,
    LiveChange, PipedText, RunOutcome, Session, TurnId, UserMessage,
};
use serde_json::Value;

use crate::{Ended, Inbox, Interrupter, Output, Reach, run};

const WAIT: Duration = Duration::from_secs(10);

/// How a run ended and what it wrote.
pub(super) struct Result {
    pub(super) ended: Ended,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

/// A run on a thread of its own.
pub(super) struct Running {
    result: mpsc::Receiver<Result>,
    interrupter: Interrupter,
}

impl Running {
    pub(super) fn result(self) -> Result {
        self.result.recv_timeout(WAIT).expect("the run ended")
    }

    /// The user presses Ctrl-C.
    pub(super) fn interrupt(&self) {
        self.interrupter.interrupt();
    }

    /// Checks that the run does not end yet.
    pub(super) fn goes_on(&self) {
        let ended = self.result.recv_timeout(Duration::from_millis(50));
        assert!(ended.is_err(), "the run ended too early");
    }
}

/// A stdout that keeps what is written, or refuses it.
#[derive(Default)]
struct Stdout {
    written: Vec<u8>,
    error: Option<io::ErrorKind>,
}

impl Write for Stdout {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.error {
            Some(error) => Err(error.into()),
            None => self.written.write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What the user runs `miso -p` with.
#[derive(Default)]
pub(super) struct Launch {
    pub(super) piped: Option<PipedText>,
    pub(super) stdout_is_terminal: bool,
    pub(super) stdout_error: Option<io::ErrorKind>,
    /// Ctrl-C was pressed before the run began.
    pub(super) interrupted_before: bool,
    /// The run can reach the Daemon again, and gives it this long; without it the Server is in
    /// the run's own process.
    pub(super) comes_back: Option<Duration>,
}

/// Where a Daemon that comes back listens.
struct Socket {
    path: PathBuf,
    listener: UnixListener,
}

impl Socket {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        // Under /tmp, not $TMPDIR: a Unix socket path is limited to about 100 bytes.
        let name = format!(
            "/tmp/mp-{}-{}.sock",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        );
        let path = PathBuf::from(name);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        Self { path, listener }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The socket stands for a Daemon that is already listening.
struct NoLaunch;

impl Launcher for NoLaunch {
    fn launch(&self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Daemon {
    session: Session,
    seq: Seq,
    lines: BufReader<UnixStream>,
    stream: UnixStream,
    /// The Client gets no updates, until it has a fresh Snapshot.
    lagged: bool,
    socket: Option<Socket>,
}

/// Runs the prompt "go" on `session`, up to the point where the Client has its Snapshot.
pub(super) fn launch(session: Session, children: Vec<Held>, launch: Launch) -> (Daemon, Running) {
    let (stream, client) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let (done, result) = mpsc::channel();
    let (interrupter, inbox) = Inbox::new();
    if launch.interrupted_before {
        interrupter.interrupt();
    }
    let socket = launch.comes_back.map(|_| Socket::new());
    let reach = socket
        .as_ref()
        .zip(launch.comes_back)
        .map(|(socket, within)| Reach {
            target: Arc::new(Target {
                socket: socket.path.clone(),
                launcher: Arc::new(NoLaunch),
                patience: WAIT,
                version: test_build_id(),
            }),
            open: OpenParams {
                start: OpenStart::New,
                cwd: PathBuf::from("/project"),
                env: Default::default(),
            },
            patience: Patience {
                within,
                pause: Duration::from_millis(5),
            },
        });
    thread::spawn(move || {
        let open = OpenParams {
            start: OpenStart::New,
            cwd: PathBuf::from("/project"),
            env: Default::default(),
        };
        let seated = Client::open_session_on_stream(client, &test_build_id(), &open).unwrap();
        let mut stdout = Stdout {
            error: launch.stdout_error,
            ..Stdout::default()
        };
        let mut stderr = Vec::new();
        let ended = run(
            seated,
            "go",
            launch.piped,
            reach,
            &inbox,
            Output {
                stdout: &mut stdout,
                stdout_is_terminal: launch.stdout_is_terminal,
                stderr: &mut stderr,
            },
        );
        let _ = done.send(Result {
            ended,
            stdout: String::from_utf8(stdout.written).unwrap(),
            stderr: String::from_utf8(stderr).unwrap(),
        });
    });
    let mut daemon = Daemon {
        session,
        seq: 0,
        lines: BufReader::new(stream.try_clone().unwrap()),
        stream,
        lagged: false,
        socket,
    };
    daemon.seat(children);
    let running = Running {
        result,
        interrupter,
    };
    (daemon, running)
}

impl Daemon {
    /// The connection drops, and what the Daemon does from here never reaches the Client.
    pub(super) fn drop_connection(&mut self) {
        self.stream.shutdown(std::net::Shutdown::Both).unwrap();
        self.lagged = true;
    }

    /// Takes the Client's next connection and answers its `hello`.
    pub(super) fn accept_again(&mut self) {
        let listener = &self.socket.as_ref().expect("a socket").listener;
        listener.set_nonblocking(true).unwrap();
        let started = std::time::Instant::now();
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(started.elapsed() < WAIT, "the Client did not connect again");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        self.lines = BufReader::new(stream.try_clone().unwrap());
        self.stream = stream;
        self.lagged = false;
        self.greet();
    }

    /// The Client connects again, resumes the Session and gets it as it is now.
    pub(super) fn come_back(&mut self) {
        self.accept_again();
        let open = self.next_open();
        let start = OpenStart::Resume {
            id: self.session.id(),
        };
        assert_eq!(open.1.start, start);
        self.opened(open.0);
        self.serve_attach(Vec::new());
    }

    fn greet(&mut self) {
        let hello = self.next_call().expect("the Client says hello");
        assert!(matches!(hello.call, ClientCall::Hello(_)));
        self.answer(
            hello.id,
            ServerResult::Hello(HelloResult::ours(test_build_id())),
        );
    }

    pub(super) fn next_open(&mut self) -> (RequestId, OpenParams) {
        let open = self.next_call().expect("the Client opens a Session");
        let ClientCall::Open(params) = open.call else {
            panic!("not an open: {:?}", open.call);
        };
        (open.id, params)
    }

    pub(super) fn opened(&mut self, id: RequestId) {
        let project = PathBuf::from("/project");
        self.answer(
            id,
            ServerResult::Opened(Opened {
                session_id: self.session.id(),
                origin: SessionOrigin::new(project.clone(), project).unwrap(),
                catalogs: Box::default(),
            }),
        );
    }

    fn seat(&mut self, children: Vec<Held>) {
        self.greet();
        let (id, _) = self.next_open();
        self.opened(id);
        self.serve_attach(children);
    }

    /// The Client attaches to the root; the id of its call.
    pub(super) fn next_attach(&mut self) -> RequestId {
        let attach = self.next_call().expect("the Client attaches");
        assert_eq!(
            attach.call,
            ClientCall::Attach(AttachParams {
                plan_reviews: false,
                session_id: self.session.id(),
            })
        );
        attach.id
    }

    /// The Client attaches, and gets the root as it is now plus the list of Subagents. Each
    /// running one's Session then answers the `turns` call the Client sends for it.
    pub(super) fn serve_attach(&mut self, children: Vec<Held>) {
        self.serve_listing(&children);
        let running = children.into_iter().filter(|child| {
            child
                .session
                .delegation()
                .is_some_and(|delegation| !delegation.is_settled())
        });
        for child in running {
            self.serve_subagent(child);
        }
    }

    /// Answers the Client's `attach`, listing `children` without their Sessions.
    pub(super) fn serve_listing(&mut self, children: &[Held]) {
        let id = self.next_attach();
        let listed = children
            .iter()
            .map(|child| ListedSubagent::of(&child.session).expect("a Subagent"))
            .collect();
        let snapshot = Snapshot::of(self.seq, self.session.clone(), listed);
        self.answer(
            id,
            ServerResult::Snapshot(Box::new(without_turns(snapshot))),
        );
        self.serve_turns();
        self.lagged = false;
    }

    /// Answers the Client's `turns` calls for the root until it has them all.
    pub(super) fn serve_turns(&mut self) {
        loop {
            let call = self.next_call().expect("the Client asks for the turns");
            let ClientCall::Turns(params) = call.call else {
                panic!("not a turns call: {:?}", call.call);
            };
            assert_eq!(params.session_id, self.session.id());
            let reply = turns_reply(call.id, &params, self.seq, &self.session);
            self.send(&reply);
            if !matches!(
                &reply,
                ServerMessage::Result { result: ServerResult::Turns(turns), .. }
                    if turns.more_before
            ) {
                break;
            }
        }
    }

    /// The Client's next call, which asks for a Subagent: its id and the Subagent's.
    pub(super) fn next_subagent(&mut self) -> (RequestId, ItemId) {
        let call = self.next_call().expect("the Client asks for the Subagent");
        let ClientCall::Turns(params) = call.call else {
            panic!("not a turns call: {:?}", call.call);
        };
        assert_ne!(params.session_id, self.session.id());
        (call.id, params.session_id)
    }

    /// Answers the Client's `turns` call for one Subagent with its Session.
    pub(super) fn serve_subagent(&mut self, child: Held) {
        let (id, subagent_id) = self.next_subagent();
        assert_eq!(subagent_id, child.session.id());
        self.answer_subagent(id, child);
    }

    pub(super) fn answer_subagent(&mut self, id: RequestId, child: Held) {
        let params = TurnsParams {
            session_id: child.session.id(),
            range: TurnRange::Last {
                n: std::num::NonZeroUsize::MAX,
            },
        };
        self.send(&turns_reply(id, &params, child.seq, &child.session));
    }

    /// The Client fell behind: it is told, and gets no more updates until it attaches again.
    pub(super) fn lag(&mut self) {
        self.update_of(&self.session.clone(), Update::Lagged);
        self.lagged = true;
    }

    /// What `steps` commit never reaches the Client, which is not told.
    pub(super) fn miss(&mut self, steps: impl FnOnce(&mut Self)) {
        self.lagged = true;
        steps(self);
        self.lagged = false;
    }

    /// Says that it is stopping (`miso stop`).
    pub(super) fn stop(&mut self) {
        self.send(&ServerMessage::DaemonStopped);
    }

    /// Ends the connection from the Daemon's side; what the Client sent can still be read.
    pub(super) fn hang_up(&mut self) {
        self.stream.shutdown(std::net::Shutdown::Write).unwrap();
    }

    /// The last line the root wrote.
    pub(super) fn seq(&self) -> Seq {
        self.seq
    }

    pub(super) fn session(&self) -> &Session {
        &self.session
    }

    /// What a successful run's stderr ends with.
    pub(super) fn resume_line(&self) -> String {
        format!("miso --resume {}\n", self.session.id())
    }

    /// Whether the Client made another connection, to the socket it reconnects by.
    pub(super) fn was_connected_to_again(&self) -> bool {
        let listener = &self.socket.as_ref().expect("a socket").listener;
        listener.set_nonblocking(true).unwrap();
        listener.accept().is_ok()
    }

    pub(super) fn send(&mut self, message: &ServerMessage) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        // A run that failed at a takeover has left, and the Daemon goes on without it.
        let _ = self.stream.write_all(&line);
    }

    fn answer(&mut self, id: RequestId, result: ServerResult) {
        self.send(&ServerMessage::ok(id, result));
    }

    pub(super) fn refuse(&mut self, id: RequestId, error: RpcError) {
        self.send(&ServerMessage::error(Some(id), error));
    }

    /// The Client's next call, or `None` once it has closed the connection.
    fn next_call(&mut self) -> Option<ClientMessage> {
        let mut line = String::new();
        let read = self.lines.read_line(&mut line).expect("a call or the end");
        (read > 0).then(|| ClientMessage::parse(&line).unwrap())
    }

    /// The Client's next request to the root.
    pub(super) fn next_request(&mut self) -> (RequestId, Action) {
        let ClientMessage { id, call } = self.next_call().expect("the Client sent a request");
        let ClientCall::Request(request) = call else {
            panic!("not a request: {call:?}");
        };
        assert_eq!(request.session_id, self.session.id());
        (id, request.action)
    }

    /// Every call the Client still sent before it closed the connection.
    pub(super) fn rest(&mut self) -> Vec<ClientCall> {
        std::iter::from_fn(|| self.next_call())
            .map(|message| message.call)
            .collect()
    }

    pub(super) fn update_of(&mut self, session: &Session, update: Update) {
        if self.lagged {
            return;
        }
        self.send(&ServerMessage::SessionUpdate {
            session_id: session.id(),
            update,
        });
    }

    /// The root commits `steps` for `request`, and its Feed says so.
    pub(super) fn commit(
        &mut self,
        request: Option<RequestId>,
        steps: impl FnOnce(&mut SessionDraft),
    ) {
        let updates = feed_commit(&mut self.session, &mut self.seq, request, steps);
        let root = self.session.clone();
        for update in updates {
            self.update_of(&root, update);
        }
    }

    /// Accepts submission `id` and queues its User Turn.
    pub(super) fn accept(&mut self, id: RequestId) -> TurnId {
        let line = self.seq + 1;
        self.reply(
            id,
            Reply::Accepted {
                seqs: line..=line,
                outcome: Some(Outcome::UserTurn),
            },
        );
        self.type_in(id, "go")
    }

    pub(super) fn reply(&mut self, id: RequestId, reply: Reply) {
        self.answer(id, ServerResult::Reply(reply));
    }

    /// Accepts request `id`, which committed `seqs`.
    pub(super) fn accept_lines(&mut self, id: RequestId, seqs: RangeInclusive<Seq>) {
        let outcome = None;
        self.reply(id, Reply::Accepted { seqs, outcome });
    }

    /// Accepts request `id`, which committed every line after `seq`.
    pub(super) fn accept_from(&mut self, id: RequestId, seq: Seq) {
        self.accept_lines(id, seq + 1..=self.seq);
    }

    /// Queues the User Turn that request `id` typed, and makes it Ready.
    pub(super) fn type_in(&mut self, id: RequestId, text: &str) -> TurnId {
        let mut turn = None;
        self.commit(Some(id), |draft| {
            turn = draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
                .ok();
        });
        let turn = turn.expect("the turn is queued");
        self.commit(None, |draft| {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
        });
        turn
    }

    /// The loop asks for a call with all that is queued, as its `request_stream` does.
    pub(super) fn submit_queued(&mut self) {
        self.commit(None, |draft| {
            draft.apply_certain_decider(|s| s.select_ready_user_turns());
        });
        self.commit(None, |draft| {
            draft.apply_certain_decider(|s| s.select_child_results());
        });
    }

    /// The model's first Event: what was submitted is taken up, and the reply starts.
    pub(super) fn first_event(&mut self) {
        self.commit(None, |draft| {
            draft
                .accept_submitting_turn_on_first_provider_event()
                .unwrap();
        });
    }

    /// Another Client's prompt is taken up alone.
    pub(super) fn take_up_theirs(&mut self) {
        self.type_in(RequestId::new_v4(), "theirs");
        self.submit_queued();
        self.first_event();
    }

    /// The model asks to run `command`, which waits for approval.
    pub(super) fn gate(&mut self, command: &str) -> ItemId {
        let mut call = None;
        self.commit(None, |draft| call = Some(gate(draft, command)));
        call.unwrap()
    }

    /// The Client denies `call` of Session `session`; what it noted.
    pub(super) fn next_denial(&mut self, session: &Session, call: ItemId) -> String {
        let message = self.next_call().expect("the Client decided");
        let ClientCall::Request(request) = message.call else {
            panic!("not a request");
        };
        assert_eq!(request.session_id, session.id());
        let Action::ToolApproval {
            tool_item_id,
            decision: Decision::Deny { note: Some(note) },
        } = request.action
        else {
            panic!("not a denial with a note: {:?}", request.action);
        };
        assert_eq!(tool_item_id, call);
        self.accept_lines(message.id, 1..=1);
        String::from(note)
    }

    /// Settles `call` of the root as denied, and the model goes on.
    pub(super) fn deny(&mut self, call: ItemId) {
        self.settle(call, Err(ToolError::denied("denied by user")));
    }

    pub(super) fn settle(
        &mut self,
        call: ItemId,
        result: std::result::Result<ToolOutput, ToolError>,
    ) {
        self.commit(Some(RequestId::new_v4()), |draft| {
            settle(draft, call, result);
        });
        self.commit(None, |draft| {
            draft.apply_certain_decider(Session::resume_assistant_continuation);
        });
    }

    /// Announces a new Subagent, whose feed starts with its whole Session.
    pub(super) fn spawn(&mut self) -> Child {
        let session = Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                self.session.id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "look".into(),
                },
                "general".into(),
            ),
        );
        self.live(LiveChange::ChildStarted {
            session_id: session.id(),
            delegation: session.delegation().unwrap().clone(),
        });
        let project = PathBuf::from("/project");
        let created = LogLine {
            seq: 1,
            at: chrono::Utc::now(),
            request_id: None,
            event: SessionEvent::Created {
                id: session.id(),
                kind: session.kind().clone(),
                origin: SessionOrigin::new(project.clone(), project).unwrap(),
                branch: None,
                created_at: chrono::Utc::now(),
                session: Box::new(session.clone()),
            },
            end: true,
        };
        self.update_of(
            &session,
            Update::Committed {
                lines: vec![created],
            },
        );
        Child { session, seq: 1 }
    }

    /// `child` commits `steps`, and its Feed says so.
    pub(super) fn commit_in(&mut self, child: &mut Child, steps: impl FnOnce(&mut SessionDraft)) {
        for update in feed_commit(&mut child.session, &mut child.seq, None, steps) {
            self.update_of(&child.session, update);
        }
    }

    /// `child` completes its Assignment, and the root holds its result and will submit it.
    pub(super) fn complete(&mut self, mut child: Child) {
        let outcome = RunOutcome::Completed {
            response: "quiet".into(),
        };
        self.commit_in(&mut child, |draft| {
            draft
                .apply_decider(|s| s.settle_delegation(outcome.clone()))
                .unwrap();
        });
        self.commit(None, |draft| {
            draft.apply_certain_decider(|s| s.import_child_result(&child.session));
            draft.emit(LiveChange::ChildEnded {
                session_id: child.session.id(),
                context_breakdown: None,
                outcome,
            });
        });
    }

    /// Reads the prompt, takes it up and starts the reply.
    pub(super) fn take_up_prompt(&mut self) {
        let (id, _) = self.next_request();
        let turn = self.accept(id);
        self.commit(None, |draft| {
            draft.apply_certain_decider(|s| s.select_ready_user_turns());
            draft
                .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
                .unwrap();
            start_reply(draft);
        });
    }

    /// The root finishes by saying `text`.
    pub(super) fn conclude(&mut self, text: &str) {
        self.say(text);
        self.finish_reply();
    }

    pub(super) fn say(&mut self, text: &str) {
        self.commit(None, |draft| {
            let delta = draft.session().response_text_delta(text).unwrap();
            draft.stream(&delta).unwrap();
        });
    }

    /// The model calls `name`, which runs and completes.
    pub(super) fn call(&mut self, name: &str, arguments: Value) {
        self.commit(None, |draft| {
            let json = arguments.to_string();
            let tool = draft
                .apply_decider(|s| s.append_provider_tool_call("fc_1", "call_1", name, &json))
                .unwrap();
            draft
                .apply_decider(|s| s.prepare_provider_tool(tool, GateRequest::new(arguments)))
                .unwrap();
            draft
                .apply_decider(|s| s.start_provider_tool_item(tool))
                .unwrap();
            let output = ToolOutput::from("output".to_string());
            draft
                .apply_decider(|s| {
                    s.settle_provider_tool(tool, ToolResult::from_execution(Ok(output), true))
                })
                .unwrap();
        });
    }

    pub(super) fn finish_reply(&mut self) {
        self.commit(None, |draft| {
            draft
                .apply_decider(Session::finalize_assistant_turn)
                .unwrap();
        });
    }

    pub(super) fn live(&mut self, change: LiveChange) {
        self.commit(None, |draft| draft.emit(change));
    }

    pub(super) fn report(&mut self, error: &str) {
        self.live(LiveChange::Error(Some(AgentError::Other(error.into()))));
    }
}

pub(super) fn start_reply(draft: &mut SessionDraft) {
    let started = draft.session().start_assistant_turn().unwrap();
    draft.stream(&started).unwrap();
}

/// A Subagent's Session as the Daemon answers with it, and its last line.
pub(super) struct Held {
    pub(super) session: Session,
    pub(super) seq: Seq,
}

/// A Subagent, as the Daemon has it.
pub(super) struct Child {
    pub(super) session: Session,
    seq: Seq,
}

impl Child {
    pub(super) fn snapshot(&self) -> Held {
        Held {
            session: self.session.clone(),
            seq: self.seq,
        }
    }
}

/// A response that ends with a call of `command`, which waits for approval.
pub(super) fn gate(draft: &mut SessionDraft, command: &str) -> ItemId {
    let arguments = serde_json::json!({ "command": command });
    let id = RequestId::new_v4();
    let call = draft
        .apply_decider(|s| {
            let json = arguments.to_string();
            s.append_provider_tool_call(format!("fc_{id}"), format!("call_{id}"), "shell", json)
        })
        .unwrap();
    let request = GateRequest {
        arguments: arguments.clone(),
        approval: Some(ApprovalRequest {
            subject: ApprovalSubject::Other,
            title: "approve".into(),
            details: arguments,
        }),
        exclusive_resource: None,
    };
    draft
        .apply_decider(|s| s.prepare_provider_tool(call, request))
        .unwrap();
    draft.apply_certain_decider(Session::await_tool_response);
    call
}

/// Settles `call` as the loop does, which ends the turn when a User Turn is Ready.
pub(super) fn settle(
    draft: &mut SessionDraft,
    call: ItemId,
    result: std::result::Result<ToolOutput, ToolError>,
) {
    draft
        .apply_decider(|s| s.settle_provider_tool(call, ToolResult::from_execution(result, false)))
        .unwrap();
    draft.settle_turn(InterruptCause::Steering);
}
