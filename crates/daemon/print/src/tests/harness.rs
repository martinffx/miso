//! The smallest scripted Daemon a run needs: it greets the Client, hands it one Session, then does
//! what the test says. Every wait has a deadline.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use miso_client::{
    ChildSnapshot, Client, ClientCall, ClientMessage, HelloResult, Incoming, OpenParams, OpenStart,
    Opened, RpcError, ServerMessage, ServerResult, Snapshot, Update, feed_commit, test_build_id,
};
use miso_core::project::SessionOrigin;
use miso_core::protocol::{Action, AgentError, Outcome, Reply, RequestId};
use miso_core::session_log::Seq;
use miso_core::tool::{GateRequest, ToolOutput, ToolResult};
use miso_core::types::event::SessionDraft;
use miso_core::types::{LiveChange, PipedText, Session, TurnId, UserMessage};
use serde_json::Value;

use crate::{Ended, Output, run};

const WAIT: Duration = Duration::from_secs(10);

/// How a run ended and what it wrote.
pub(super) struct Result {
    pub(super) ended: Ended,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

/// A run on a thread of its own.
pub(super) struct Running(mpsc::Receiver<Result>);

impl Running {
    pub(super) fn result(self) -> Result {
        self.0.recv_timeout(WAIT).expect("the run ended")
    }
}

/// What the user runs `miso -p` with.
#[derive(Default)]
pub(super) struct Launch {
    pub(super) piped: Option<PipedText>,
    pub(super) stdout_is_terminal: bool,
}

pub(super) struct Daemon {
    session: Session,
    seq: Seq,
    lines: BufReader<UnixStream>,
    stream: UnixStream,
}

/// Runs the prompt "go" on `session`, up to the point where the Client has its Snapshot.
pub(super) fn launch(
    session: Session,
    children: Vec<ChildSnapshot>,
    launch: Launch,
) -> (Daemon, Running) {
    let (stream, client) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let open = OpenParams {
            start: OpenStart::New,
            cwd: PathBuf::from("/project"),
            env: Default::default(),
        };
        let seated = Client::open_session_on_stream(client, &test_build_id(), &open).unwrap();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let ended = run(
            seated,
            "go",
            launch.piped,
            Output {
                stdout: &mut stdout,
                stdout_is_terminal: launch.stdout_is_terminal,
                stderr: &mut stderr,
            },
        );
        let _ = done.send(Result {
            ended,
            stdout: String::from_utf8(stdout).unwrap(),
            stderr: String::from_utf8(stderr).unwrap(),
        });
    });
    let mut daemon = Daemon {
        session,
        seq: 0,
        lines: BufReader::new(stream.try_clone().unwrap()),
        stream,
    };
    daemon.seat(children);
    (daemon, Running(result))
}

impl Daemon {
    fn seat(&mut self, children: Vec<ChildSnapshot>) {
        let hello = self.next_call().expect("the Client says hello");
        assert!(matches!(hello.call, ClientCall::Hello(_)));
        self.answer(
            hello.id,
            ServerResult::Hello(HelloResult::ours(test_build_id())),
        );
        let open = self.next_call().expect("the Client opens a Session");
        assert!(matches!(open.call, ClientCall::Open(_)));
        let project = PathBuf::from("/project");
        self.answer(
            open.id,
            ServerResult::Opened(Opened {
                session_id: self.session.id(),
                origin: SessionOrigin::new(project.clone(), project).unwrap(),
                catalogs: Box::default(),
            }),
        );
        let attach = self.next_call().expect("the Client attaches");
        assert!(matches!(attach.call, ClientCall::Attach(_)));
        let snapshot = Snapshot::of(self.seq, self.session.clone(), children);
        self.answer(attach.id, ServerResult::Snapshot(Box::new(snapshot)));
    }

    pub(super) fn session(&self) -> &Session {
        &self.session
    }

    /// What a successful run's stderr ends with.
    pub(super) fn resume_line(&self) -> String {
        format!("miso --resume {}\n", self.session.id())
    }

    fn send(&mut self, message: &ServerMessage) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        self.stream.write_all(&line).unwrap();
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
        self.answer(
            id,
            ServerResult::Reply(Reply::Accepted {
                seqs: 1..=1,
                outcome: Some(Outcome::UserTurn),
            }),
        );
        let mut turn = None;
        self.commit(Some(id), |draft| {
            turn = draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("go")))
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
