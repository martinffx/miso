use super::*;
use crate::test_support::{
    Fixture, Gate, Script, answered, delivered, eventually, instant, until_session,
};
use miso_client::FilesParams;
use miso_client::GitParams;
use miso_client::OpenParams;
use miso_client::OpenStart;
use miso_client::ShutdownParams;
use miso_client::Update;
use miso_client::{HelloParams, test_build_id};
use miso_core::git_snapshot::GitSnapshot;
use miso_core::protocol::Decision;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{ReadHalf, WriteHalf, duplex, split};
use tokio::task::JoinHandle;
use uuid::Uuid;

fn env() -> ClientEnv {
    ClientEnv::from_vars([("SHELL", "/bin/sh")])
}

impl Fixture {
    /// A Client on a duplex pipe to a task serving it.
    fn connect(&self) -> Client {
        self.connect_with(1 << 20)
    }

    /// A Client whose pipe holds `buffer` bytes each way, so a Client that does not read soon
    /// holds the Server up.
    fn connect_with(&self, buffer: usize) -> Client {
        self.connect_to(Server::new(self.registry.clone(), test_build_id()), buffer)
    }

    /// A Client on a duplex pipe to `server`, which the test may hold a clone of.
    fn connect_to(&self, server: Server, buffer: usize) -> Client {
        let (near, far) = duplex(buffer);
        let ((client_in, client_out), (server_in, server_out)) = (split(near), split(far));
        Client {
            writer: Writer::new(client_out),
            reader: Reader::new(client_in),
            served: tokio::spawn(async move { server.serve(server_in, server_out).await }),
            launch: self.launch(),
            updates: VecDeque::new(),
        }
    }

    /// A Client that has said hello and opened `start`.
    async fn open(&self, start: OpenStart) -> (Client, Uuid) {
        let mut client = self.connect();
        client.hello().await;
        let id = client.open(start).await;
        (client, id)
    }

    /// Follows a root without a connection, as a test's own eyes on it.
    async fn probe(&self, id: Uuid) -> Attached {
        self.registry
            .open(OpenStart::Resume { id }, self.launch(), env())
            .await
            .unwrap()
    }

    /// A Client of a Server that writes no line over `LIMIT`, with `id` open.
    async fn open_limited(&self, start: OpenStart) -> (Client, Uuid) {
        let server = Server::with_max_line(self.registry.clone(), LIMIT, test_build_id());
        let mut client = self.connect_to(server, 1 << 20);
        client.hello().await;
        let id = client.open(start).await;
        (client, id)
    }
}

/// Room for every answer here but the ones made to be too big.
const LIMIT: usize = 64 * 1024;

struct Client {
    writer: Writer<WriteHalf<tokio::io::DuplexStream>>,
    reader: Reader<ReadHalf<tokio::io::DuplexStream>, ServerMessage>,
    served: JoinHandle<io::Result<()>>,
    launch: PathBuf,
    /// The updates read while waiting for a response, in order.
    updates: VecDeque<(Uuid, Update)>,
}

type Response = Result<ServerResult, RpcError>;

impl Client {
    async fn send(&mut self, id: Uuid, call: ClientCall) {
        self.writer.send(&ClientMessage { id, call }).await.unwrap();
    }

    async fn read(&mut self) -> ServerMessage {
        let next = tokio::time::timeout(Duration::from_secs(10), self.reader.next())
            .await
            .expect("the server answers");
        next.unwrap().unwrap().unwrap()
    }

    /// The next response, split into its id and outcome; updates before it are kept.
    async fn recv(&mut self) -> (Option<Uuid>, Response) {
        loop {
            match self.read().await {
                ServerMessage::Result { id, result } => return (Some(id), Ok(result)),
                ServerMessage::Error { id, error } => return (id, Err(error)),
                ServerMessage::SessionUpdate { session_id, update } => {
                    self.updates.push_back((session_id, update));
                }
                // About the connection, not an answer to a call.
                ServerMessage::DaemonStopped | ServerMessage::SelfUpdateStatus(_) => {}
            }
        }
    }

    /// The next update, which may already have been read while waiting for a response.
    async fn next_update(&mut self) -> (Uuid, Update) {
        if let Some(update) = self.updates.pop_front() {
            return update;
        }
        match self.read().await {
            ServerMessage::SessionUpdate { session_id, update } => (session_id, update),
            other => panic!("expected an update, got {other:?}"),
        }
    }

    /// Asserts that nothing more is sent for `quiet`.
    async fn assert_silent(&mut self, quiet: Duration) {
        assert!(self.updates.is_empty(), "{:?}", self.updates);
        if let Ok(next) = tokio::time::timeout(quiet, self.reader.next()).await {
            panic!("expected silence, got {next:?}");
        }
    }

    /// Sends `call` under `id` and reads its response.
    async fn call_with(&mut self, id: Uuid, call: ClientCall) -> Response {
        self.send(id, call).await;
        let (answered, outcome) = self.recv().await;
        assert_eq!(answered, Some(id));
        outcome
    }

    async fn call(&mut self, call: ClientCall) -> Response {
        self.call_with(Uuid::new_v4(), call).await
    }

    async fn hello(&mut self) {
        let result = self
            .call(ClientCall::Hello(HelloParams::ours(test_build_id())))
            .await;
        assert!(matches!(result, Ok(ServerResult::Hello(_))), "{result:?}");
    }

    async fn try_open(&mut self, start: OpenStart) -> Response {
        let params = OpenParams {
            start,
            cwd: self.launch.clone(),
            env: BTreeMap::from([("SHELL".into(), "/bin/sh".into())]),
        };
        self.call(ClientCall::Open(params)).await
    }

    async fn open(&mut self, start: OpenStart) -> Uuid {
        match self.try_open(start).await {
            Ok(ServerResult::Opened(opened)) => opened.session_id,
            other => panic!("expected the Session to open, got {other:?}"),
        }
    }

    /// A request under Request Id `id`, and its reply.
    async fn request_with(&mut self, id: Uuid, session_id: Uuid, action: Action) -> Reply {
        let params = RequestParams { session_id, action };
        match self.call_with(id, ClientCall::Request(params)).await {
            Ok(ServerResult::Reply(reply)) => reply,
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    async fn request(&mut self, session_id: Uuid, action: Action) -> Reply {
        self.request_with(Uuid::new_v4(), session_id, action).await
    }

    async fn submit(&mut self, session_id: Uuid, text: &str) -> Reply {
        self.request(session_id, submission(text)).await
    }

    /// Hangs up and waits for the server to end the connection.
    async fn hang_up(self) {
        drop((self.writer, self.reader));
        self.served.await.unwrap().unwrap();
    }

    /// Hangs up while updates may still be on their way: the Server's write to the closed pipe
    /// may fail, and that is how it ends the connection.
    async fn leave(self) {
        drop((self.writer, self.reader));
        if let Err(error) = self.served.await.unwrap() {
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe, "{error}");
        }
    }

    /// Attaches to `session_id`, answering with the Snapshot the attach lists.
    async fn attach_snapshot(&mut self, session_id: Uuid) -> miso_client::Snapshot {
        match self
            .call(ClientCall::Attach(miso_client::AttachParams {
                plan_reviews: false,
                session_id,
            }))
            .await
        {
            Ok(ServerResult::Snapshot(snapshot)) => *snapshot,
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    /// The `turns` answer that starts loading Subagent `subagent_id` of the open root, or its
    /// refusal.
    async fn subagent(&mut self, subagent_id: Uuid) -> Response {
        self.call(ClientCall::Turns(miso_client::TurnsParams {
            session_id: subagent_id,
            range: miso_client::TurnRange::Last {
                n: std::num::NonZeroUsize::MAX,
            },
        }))
        .await
    }

    /// Loads a Session, the root's or a Subagent's, as a Client does, by asking for `turns`
    /// until none are missing.
    async fn load_session(&mut self, session_id: Uuid) -> miso_client::Snapshot {
        let (mut pages, mut call) = miso_client::Pages::of(session_id);
        loop {
            let reply = match self.call(call.call).await {
                Ok(ServerResult::Turns(reply)) => *reply,
                other => panic!("expected turns, got {other:?}"),
            };
            match pages.answered(reply) {
                miso_client::Paged::Ask(next) => call = next,
                miso_client::Paged::Whole(snapshot) => return *snapshot,
            }
        }
    }
}

fn submission(text: &str) -> Action {
    Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: text.into(),
    }
}

/// An `Accepted` reply's outcome.
fn outcome(reply: &Reply) -> Option<&Outcome> {
    match reply {
        Reply::Accepted { outcome, .. } => outcome.as_ref(),
        other => panic!("expected an accepted reply, got {other:?}"),
    }
}

mod acp;
mod catalogs;
mod find;
mod following;
mod large_sessions;
mod large_sessions_bench;
mod limits;
mod plan_handoff;
mod sessions;
mod stop;
mod turns;
mod update;

#[tokio::test(flavor = "multi_thread")]
async fn a_submit_is_accepted_as_a_user_turn() {
    let f = Fixture::new(instant("hi there")).await;
    let (mut client, id) = f.open(OpenStart::New).await;

    let reply = client.submit(id, "hello").await;

    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "hi there")).await;
    drop(probe);
    client.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_with_the_same_id_gets_the_same_reply_and_acts_once() {
    let f = Fixture::new(instant("hi there")).await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let request_id = Uuid::new_v4();
    let action = submission("hello");

    let first = client.request_with(request_id, id, action.clone()).await;
    let again = client.request_with(request_id, id, action.clone()).await;

    assert_eq!(first, again);
    // A second stream sending the same id gets the same reply from the root's index.
    let (mut second, same) = f.open(OpenStart::Resume { id }).await;
    assert_eq!(same, id);
    let retried = second.request_with(request_id, id, action).await;
    assert_eq!(first, retried);

    let probe = f.probe(id).await;
    let session = until_session(&probe, |session| answered(session, "hi there")).await;
    assert_eq!(session.turns().len(), 2, "one User Turn and its answer");
    assert_eq!(f.model.received_requests().await.unwrap().len(), 1);
    drop(probe);
    client.hang_up().await;
    second.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_decision_wins_across_two_clients() {
    let f = Fixture::new(Script::ShellCall).await;
    let (mut first, id) = f.open(OpenStart::New).await;
    let (mut second, same) = f.open(OpenStart::Resume { id }).await;
    assert_eq!(same, id);
    first.submit(id, "run it").await;
    let probe = f.probe(id).await;
    let parked = until_session(&probe, |session| !session.awaiting_approvals().is_empty()).await;
    let tool_item_id = parked.awaiting_approvals()[0].id();
    let decide = |decision| Action::ToolApproval {
        tool_item_id,
        decision,
    };

    let won = first
        .request(id, decide(Decision::Deny { note: None }))
        .await;
    let lost = second
        .request(id, decide(Decision::Approve { note: None }))
        .await;

    assert!(matches!(won, Reply::Accepted { .. }), "{won:?}");
    assert!(matches!(lost, Reply::Rejected { .. }), "{lost:?}");
    drop(probe);
    first.hang_up().await;
    second.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_moves_only_the_caller_and_the_old_root_keeps_running() {
    let f = Fixture::new(Script::Text {
        text: "old turn done",
        delay: Duration::from_millis(500),
    })
    .await;
    let (mut caller, old) = f.open(OpenStart::New).await;
    let (mut other, same) = f.open(OpenStart::Resume { id: old }).await;
    assert_eq!(same, old);
    caller.submit(old, "work").await;

    let reply = caller.submit(old, "/clear").await;

    let Some(Outcome::NewSession {
        session_id: Some(fresh),
    }) = outcome(&reply)
    else {
        panic!("expected a new Session, got {reply:?}");
    };
    assert_ne!(*fresh, old);
    assert_eq!(f.roots().len(), 2, "the old root and the fresh one");
    // The other connection is still on the old root, whose turn runs to its end.
    let probe = f.probe(old).await;
    until_session(&probe, |session| answered(session, "old turn done")).await;
    let reply = other.submit(old, "again").await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    // The caller drives the fresh root, and the old id no longer names its root.
    let fresh = *fresh;
    let on_fresh = caller.submit(fresh, "hello").await;
    assert_eq!(outcome(&on_fresh), Some(&Outcome::UserTurn), "{on_fresh:?}");
    let on_old = caller.submit(old, "stale").await;
    assert!(matches!(on_old, Reply::Rejected { .. }), "{on_old:?}");
    drop(probe);
    caller.hang_up().await;
    other.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retried_clear_gets_the_same_reply_and_opens_one_root() {
    let f = Fixture::new(instant("answer")).await;
    let (mut client, old) = f.open(OpenStart::New).await;
    // Held, so the idle old root is not stopped and counted out while the test looks.
    let probe = f.probe(old).await;
    let request_id = Uuid::new_v4();

    let first = client
        .request_with(request_id, old, submission("/clear"))
        .await;
    let again = client
        .request_with(request_id, old, submission("/clear"))
        .await;

    assert_eq!(first, again);
    assert_eq!(f.roots().len(), 2, "one fresh root, not two");
    drop(probe);
    client.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_with_arguments_is_left_to_the_loop_to_refuse() {
    let f = Fixture::new(instant("answer")).await;
    let (mut client, id) = f.open(OpenStart::New).await;

    let reply = client.submit(id, "/clear the cache").await;

    assert!(matches!(reply, Reply::Rejected { .. }), "{reply:?}");
    assert_eq!(f.roots(), [id], "no fresh root was opened");
    client.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_answers_its_versions_whatever_the_clients_and_the_calls_that_need_it_wait() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();

    let early = client.try_open(OpenStart::New).await;
    let other = client
        .call(ClientCall::Hello(HelloParams {
            version: "0.0.1+old".parse().unwrap(),
            min_supported: "99.0.0".parse().unwrap(),
        }))
        .await;
    let opened = client.try_open(OpenStart::New).await;

    assert!(
        matches!(early, Err(RpcError::InvalidRequest(_))),
        "{early:?}"
    );
    let Ok(ServerResult::Hello(answer)) = other else {
        panic!("expected hello to answer, got {other:?}");
    };
    assert_eq!(answer, HelloResult::ours(test_build_id()));
    assert!(matches!(opened, Ok(ServerResult::Opened(_))), "{opened:?}");
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_needs_hello_then_answers_and_only_then_asks_the_daemon_to_stop() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut client = f.connect_to(server.clone(), 1 << 20);
    let stopping = || tokio::time::timeout(Duration::from_millis(300), server.shutdown_requested());

    let early = client
        .call(ClientCall::Shutdown(ShutdownParams::default()))
        .await;
    assert!(
        matches!(early, Err(RpcError::InvalidRequest(_))),
        "{early:?}"
    );
    assert!(
        stopping().await.is_err(),
        "a refused shutdown stops nothing"
    );

    client.hello().await;
    let answered = client
        .call(ClientCall::Shutdown(ShutdownParams::default()))
        .await;

    assert!(
        matches!(answered, Ok(ServerResult::Shutdown)),
        "{answered:?}"
    );
    assert_eq!(
        stopping().await.expect("the Daemon is told to stop"),
        ShutdownKind::Restart
    );
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_needs_an_open_root_and_an_unknown_session_does_not_open() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();
    let params = || {
        ClientCall::Request(RequestParams {
            session_id: Uuid::new_v4(),
            action: submission("hello"),
        })
    };
    let before_hello = client.call(params()).await;
    client.hello().await;
    let before_open = client.call(params()).await;

    let unknown = client
        .try_open(OpenStart::Resume { id: Uuid::new_v4() })
        .await;

    assert!(matches!(before_hello, Err(RpcError::InvalidRequest(_))));
    assert!(matches!(
        before_open,
        Err(RpcError::Server(ServerError::NotLive))
    ));
    assert!(matches!(
        unknown,
        Err(RpcError::Server(ServerError::NotFound { .. }))
    ));
    assert!(f.roots().is_empty());
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_that_fails_answers_an_error_naming_the_problem() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();
    client.hello().await;

    let nothing_to_continue = client.try_open(OpenStart::Continue).await;

    let Err(RpcError::Server(ServerError::NotFound { message })) = nothing_to_continue else {
        panic!("expected NotFound, got {nothing_to_continue:?}");
    };
    assert!(message.contains("no stored session found"), "{message}");
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_line_gets_an_error_and_the_client_is_still_served() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();
    let id = Uuid::new_v4();
    client
        .writer
        .send(&json!({"jsonrpc": "2.0", "id": id, "method": "explode"}))
        .await
        .unwrap();

    let (answered, outcome) = client.recv().await;

    assert_eq!(answered, Some(id));
    assert!(matches!(outcome, Err(RpcError::MethodNotFound(_))));
    client.hello().await;
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_from_a_newer_client_with_extra_fields_is_served() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();
    let id = Uuid::new_v4();
    client
        .writer
        .send(&json!({
            "jsonrpc": "2.0", "id": id, "method": "hello", "trace": "t",
            "params": {"version": HelloParams::ours(test_build_id()).version, "features": ["more"]},
        }))
        .await
        .unwrap();

    let (answered, outcome) = client.recv().await;

    assert_eq!(answered, Some(id));
    assert!(matches!(outcome, Ok(ServerResult::Hello(_))), "{outcome:?}");
    client.hang_up().await;
}

/// The `files` call for `session_id`, and its response.
async fn file_paths(client: &mut Client, session_id: Uuid) -> Response {
    let params = FilesParams { session_id };
    client.call(ClientCall::Files(params)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn files_come_from_the_sessions_workspace_root_not_the_clients_directory() {
    let f = Fixture::new(instant("answer")).await;
    let root = f.launch();
    let nested = root.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(root.join("top.txt"), "top").unwrap();
    std::fs::write(nested.join("inner.txt"), "inner").unwrap();
    let init = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(init.success());
    let mut client = f.connect();
    client.launch = nested;
    client.hello().await;
    let id = client.open(OpenStart::New).await;

    let Ok(ServerResult::Files(files)) = file_paths(&mut client, id).await else {
        panic!("expected files");
    };

    let mut paths: Vec<_> = files.into_iter().map(|file| file.path).collect();
    paths.sort();
    // Neither the Daemon's own directory (this repository) nor the Client's nested directory.
    assert_eq!(paths, ["nested/inner.txt", "top.txt"]);
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_need_hello_and_the_open_root() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();
    let before_hello = file_paths(&mut client, Uuid::new_v4()).await;
    client.hello().await;
    let before_open = file_paths(&mut client, Uuid::new_v4()).await;
    let id = client.open(OpenStart::New).await;

    let other_session = file_paths(&mut client, Uuid::new_v4()).await;
    let own_session = file_paths(&mut client, id).await;

    assert!(matches!(before_hello, Err(RpcError::InvalidRequest(_))));
    assert!(matches!(
        before_open,
        Err(RpcError::Server(ServerError::NotLive))
    ));
    assert!(matches!(
        other_session,
        Err(RpcError::Server(ServerError::NotLive))
    ));
    assert!(matches!(own_session, Ok(ServerResult::Files(_))));
    client.hang_up().await;
}

/// The `git` call for `session_id`, and its response.
async fn git_snapshot(client: &mut Client, session_id: Uuid) -> Response {
    client.call(ClientCall::Git(GitParams { session_id })).await
}

/// A repository at `path` on branch `branch`, with no commit.
fn init_repo(path: &std::path::Path, branch: &str) {
    std::fs::create_dir_all(path).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "--quiet", "-b", branch])
        .current_dir(path)
        .status()
        .unwrap();
    assert!(init.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn git_probes_the_sessions_workspace_root_not_the_clients_directory() {
    let f = Fixture::new(instant("answer")).await;
    init_repo(&f.launch(), "trunk");
    let (first, id) = f.open(OpenStart::New).await;
    // A second Client joins from another repository: the Session keeps its own root.
    let elsewhere = tempfile::TempDir::new().unwrap();
    init_repo(elsewhere.path(), "elsewhere");
    let mut second = f.connect();
    second.launch = elsewhere.path().to_path_buf();
    second.hello().await;
    assert_eq!(second.open(OpenStart::Resume { id }).await, id);

    let answer = git_snapshot(&mut second, id).await;

    // Neither this repository (the Daemon's directory) nor the Client's.
    assert!(
        matches!(&answer, Ok(ServerResult::Git(Some(snapshot)))
            if *snapshot == GitSnapshot::branch("trunk", None)),
        "{answer:?}"
    );
    first.hang_up().await;
    second.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn git_needs_hello_and_the_open_root() {
    let f = Fixture::new(instant("answer")).await;
    let mut client = f.connect();
    let before_hello = git_snapshot(&mut client, Uuid::new_v4()).await;
    client.hello().await;
    let before_open = git_snapshot(&mut client, Uuid::new_v4()).await;
    let id = client.open(OpenStart::New).await;

    let other_session = git_snapshot(&mut client, Uuid::new_v4()).await;
    let own_session = git_snapshot(&mut client, id).await;

    assert!(matches!(before_hello, Err(RpcError::InvalidRequest(_))));
    assert!(matches!(
        before_open,
        Err(RpcError::Server(ServerError::NotLive))
    ));
    assert!(matches!(
        other_session,
        Err(RpcError::Server(ServerError::NotLive))
    ));
    assert!(matches!(own_session, Ok(ServerResult::Git(_))));
    client.hang_up().await;
}

/// A repository at `tmp/plant` whose `core.fsmonitor` creates the returned marker if git runs it,
/// holding one untracked file: a repo planted where a Client then opens its Workspace Root.
fn planted_repo(f: &Fixture) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root = f.tmp.path().canonicalize().unwrap().join("plant");
    init_repo(&root, "trunk");
    std::fs::write(root.join("a.txt"), "x").unwrap();
    let marker = f.tmp.path().join("marker");
    let script = f.tmp.path().join("fsmonitor.sh");
    std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = std::process::Command::new("git")
        .args(["config", "core.fsmonitor", script.to_str().unwrap()])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(config.success());
    (root, marker)
}

/// What the `git` and `files` calls answer for the planted repo opened as a root: its git
/// status, whether `a.txt` shows as changed, and whether git ran the planted `core.fsmonitor`.
async fn git_calls_in_planted_repo(
    mode: miso_core::config::SandboxMode,
    trust: Option<miso_core::config::DirectoryTrust>,
) -> Option<(Option<GitSnapshot>, bool, bool)> {
    if mode != miso_core::config::SandboxMode::Off
        && matches!(
            miso_tools::availability(),
            miso_tools::Availability::Unavailable(_)
        )
    {
        return None;
    }
    let f = Fixture::with_sandbox(instant("answer"), mode, "plant", trust).await;
    let (root, marker) = planted_repo(&f);
    let mut client = f.connect();
    client.launch = root;
    client.hello().await;
    let id = client.open(OpenStart::New).await;
    let git = match git_snapshot(&mut client, id).await {
        Ok(ServerResult::Git(snapshot)) => snapshot,
        other => panic!("expected a git answer: {other:?}"),
    };
    let changed = match file_paths(&mut client, id).await {
        Ok(ServerResult::Files(files)) => files
            .iter()
            .any(|file| file.path == "a.txt" && file.git_changed),
        other => panic!("expected files: {other:?}"),
    };
    client.hang_up().await;
    Some((git, changed, marker.exists()))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undecided_root_gets_no_git_while_a_sandbox_is_active() {
    use miso_core::config::DirectoryTrust::Untrusted;
    use miso_core::config::SandboxMode;
    for trust in [None, Some(Untrusted)] {
        if let Some(seen) = git_calls_in_planted_repo(SandboxMode::On, trust).await {
            assert_eq!(
                seen,
                (Some(GitSnapshot::NoBranch), false, false),
                "{trust:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_root_gets_git_while_a_sandbox_is_active() {
    use miso_core::config::DirectoryTrust::Trusted;
    use miso_core::config::SandboxMode;
    if let Some((git, changed, _)) = git_calls_in_planted_repo(SandboxMode::On, Some(Trusted)).await
    {
        assert_eq!(git, Some(GitSnapshot::branch("trunk", None)));
        assert!(changed);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_gets_git_with_the_sandbox_off() {
    use miso_core::config::SandboxMode;
    let (git, changed, _) = git_calls_in_planted_repo(SandboxMode::Off, None)
        .await
        .unwrap();
    assert_eq!(git, Some(GitSnapshot::branch("trunk", None)));
    assert!(changed);
}

/// Saves `root` as trusted from the followed Session `id`, and waits for the Live Config to
/// show it.
async fn save_trust(client: &mut Client, id: Uuid, root: &std::path::Path) {
    use miso_core::config::DirectoryTrust::Trusted;
    use miso_core::config::{Setting, TrustKey};
    use miso_core::types::LiveChange;
    let key = TrustKey::new(root).unwrap();
    let setting = Setting::ProjectTrust(key.clone(), Trusted);
    let reply = client.request(id, Action::SetSetting(setting)).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    loop {
        let (from, update) = client.next_update().await;
        if let (
            true,
            Update::Live {
                change: LiveChange::Config(config),
                ..
            },
        ) = (from == id, update)
            && config.saved.projects.get(&key) == Some(&Trusted)
        {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_resumed_after_the_trust_answer_on_the_same_connection_is_trusted() {
    use miso_client::AttachParams;
    use miso_core::config::SandboxMode;
    if matches!(
        miso_tools::availability(),
        miso_tools::Availability::Unavailable(_)
    ) {
        return;
    }
    let f = Fixture::with_sandbox(instant("answer"), SandboxMode::On, "plant", None).await;
    let (root, _) = planted_repo(&f);
    // A stored Session of the undecided folder, which no Client holds any longer.
    let mut author = f.connect();
    author.launch = root.clone();
    author.hello().await;
    let stored_id = author.open(OpenStart::New).await;
    author.submit(stored_id, "hello").await;
    let probe = f.probe(stored_id).await;
    until_session(&probe, |session| answered(session, "answer")).await;
    drop(probe);
    author.hang_up().await;
    eventually("the author's root stops", || f.roots().is_empty()).await;

    // What the thread does: ask on a new Session, save, wait for the Live Config, then open the
    // stored Session on the same connection.
    let mut client = f.connect();
    client.launch = root.clone();
    client.hello().await;
    let temporary = client.open(OpenStart::New).await;
    let attached = client
        .call(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: temporary,
        }))
        .await;
    assert!(
        matches!(attached, Ok(ServerResult::Snapshot(_))),
        "{attached:?}"
    );
    let before = git_snapshot(&mut client, temporary).await;
    assert!(
        matches!(before, Ok(ServerResult::Git(Some(GitSnapshot::NoBranch)))),
        "{before:?}"
    );
    save_trust(&mut client, temporary, &root).await;
    let resumed = client.open(OpenStart::Resume { id: stored_id }).await;

    assert_eq!(resumed, stored_id);
    let git = git_snapshot(&mut client, resumed).await;
    assert!(
        matches!(&git, Ok(ServerResult::Git(Some(snapshot)))
            if *snapshot == GitSnapshot::branch("trunk", None)),
        "{git:?}"
    );
    client.hang_up().await;
}
