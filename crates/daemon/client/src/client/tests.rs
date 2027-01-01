use super::*;
use crate::protocol::test_build_id;
use crate::protocol::{
    AttachParams, ClientCall, HelloParams, HelloResult, OpenParams, OpenStart, Opened, RpcError,
    ServerError, ServerResult, SessionEntry, SessionsParams, Snapshot, Update,
};
use miso_core::test_support::write_script;
use miso_core::types::Session;
use miso_session::test_origin;
use std::cell::Cell;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

const PATIENCE: Duration = Duration::from_secs(5);

/// Never starts anything, and counts how often it was asked to.
#[derive(Default)]
struct Idle {
    launches: Cell<usize>,
}

impl Launcher for Idle {
    fn launch(&self) -> io::Result<()> {
        self.launches.set(self.launches.get() + 1);
        Ok(())
    }
}

/// "Starts the Daemon" by listening on `socket` from a thread that serves `serve` once.
struct StartsServer {
    socket: PathBuf,
    launches: Arc<AtomicUsize>,
}

impl Launcher for StartsServer {
    fn launch(&self) -> io::Result<()> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        let listener = UnixListener::bind(&self.socket)?;
        thread::spawn(move || {
            let _ = listener.accept();
        });
        Ok(())
    }
}

fn socket_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("daemon.sock")
}

fn hello(id: Uuid) -> ClientMessage {
    ClientMessage {
        id,
        call: ClientCall::Hello(HelloParams::ours(test_build_id())),
    }
}

fn wait_for(client: &Client, wanted: usize) -> Vec<Inbound> {
    let mut got = Vec::new();
    let deadline = Instant::now() + PATIENCE;
    while got.len() < wanted && Instant::now() < deadline {
        got.extend(client.drain());
        thread::sleep(Duration::from_millis(5));
    }
    got
}

#[test]
fn connects_to_a_running_daemon_without_starting_one() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let listener = UnixListener::bind(&socket).unwrap();
    let launcher = Idle::default();

    Client::connect(&socket, &launcher, PATIENCE).unwrap();

    assert_eq!(launcher.launches.get(), 0);
    drop(listener);
}

#[test]
fn starts_the_daemon_when_none_is_listening_then_connects() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let launches = Arc::new(AtomicUsize::new(0));
    let launcher = StartsServer {
        socket: socket.clone(),
        launches: launches.clone(),
    };

    Client::connect(&socket, &launcher, PATIENCE).unwrap();

    assert_eq!(launches.load(Ordering::SeqCst), 1);
}

#[test]
fn a_socket_left_by_a_dead_daemon_counts_as_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    // The kernel can still accept for a moment after the listener closes (seen on macOS under
    // load); the test starts once the socket is really stale.
    let deadline = Instant::now() + PATIENCE;
    while UnixStream::connect(&socket).is_ok() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let launches = Arc::new(AtomicUsize::new(0));
    struct ReplacesSocket(PathBuf, Arc<AtomicUsize>);
    impl Launcher for ReplacesSocket {
        fn launch(&self) -> io::Result<()> {
            self.1.fetch_add(1, Ordering::SeqCst);
            std::fs::remove_file(&self.0)?;
            let listener = UnixListener::bind(&self.0)?;
            thread::spawn(move || {
                let _ = listener.accept();
            });
            Ok(())
        }
    }

    Client::connect(
        &socket,
        &ReplacesSocket(socket.clone(), launches.clone()),
        PATIENCE,
    )
    .unwrap();

    assert_eq!(launches.load(Ordering::SeqCst), 1);
}

#[test]
fn gives_up_at_the_deadline_when_the_daemon_never_comes_up() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let launcher = Idle::default();

    let error = Client::connect(&socket, &launcher, Duration::from_millis(100))
        .err()
        .expect("no daemon");

    assert!(matches!(error, ConnectError::NotStarted { .. }), "{error}");
    assert!(error.to_string().contains("daemon.sock"), "{error}");
    assert!(error.to_string().contains("miso.log"), "{error}");
    assert_eq!(
        launcher.launches.get(),
        1,
        "started once, not on every retry"
    );
}

#[test]
fn another_error_is_not_read_as_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("file");
    std::fs::write(&blocker, b"").unwrap();
    let launcher = Idle::default();

    let error = Client::connect(&blocker.join("daemon.sock"), &launcher, PATIENCE)
        .err()
        .expect("not a directory");

    assert!(matches!(error, ConnectError::Io { .. }), "{error}");
    assert_eq!(launcher.launches.get(), 0);
}

#[test]
fn a_launcher_that_fails_is_reported() {
    struct Broken;
    impl Launcher for Broken {
        fn launch(&self) -> io::Result<()> {
            Err(io::Error::other("no exe"))
        }
    }
    let dir = tempfile::tempdir().unwrap();

    let error = Client::connect(&socket_in(&dir), &Broken, PATIENCE)
        .err()
        .expect("cannot launch");

    assert!(matches!(error, ConnectError::Launch(_)), "{error}");
}

#[test]
fn reads_server_messages_off_the_socket_and_writes_ours() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let listener = UnixListener::bind(&socket).unwrap();
    let session_id = Uuid::new_v4();
    let request_id = Uuid::new_v4();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let mut stream = stream;
        let answers = [
            ServerMessage::ok(request_id, ServerResult::Shutdown),
            ServerMessage::SessionUpdate {
                session_id,
                update: Update::Closed,
            },
        ];
        for answer in answers {
            writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        }
        writeln!(stream, "not json").unwrap();
        line
    });
    let mut client = Client::connect(&socket, &Idle::default(), PATIENCE).unwrap();

    client.send(&hello(request_id)).unwrap();
    let got = wait_for(&client, 4);

    let sent = server.join().unwrap();
    assert_eq!(
        Incoming::parse(&sent),
        Ok::<_, Fault>(hello(request_id)),
        "the server read what the Client wrote"
    );
    assert!(
        matches!(
            got.as_slice(),
            [
                Inbound::Message(ServerMessage::Result {
                    result: ServerResult::Shutdown,
                    ..
                }),
                Inbound::Message(ServerMessage::SessionUpdate {
                    update: Update::Closed,
                    ..
                }),
                Inbound::Malformed(_),
                Inbound::Disconnected(None),
            ]
        ),
        "{got:?}"
    );
}

#[test]
fn reports_the_end_of_the_stream_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::connect(&socket, &Idle::default(), PATIENCE).unwrap();
    drop(listener.accept().unwrap());

    let got = wait_for(&client, 1);

    assert!(
        matches!(got.as_slice(), [Inbound::Disconnected(None)]),
        "{got:?}"
    );
}

#[test]
fn the_daemon_is_started_in_a_session_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = dir.path().join("miso");
    let pid_file = dir.path().join("pid");
    let pid_file_path = pid_file.display();
    // Written whole: `mv` puts it in place once the pid is in it.
    write_script(
        &daemon,
        &format!(
            "echo $$ > '{pid_file_path}.new' && mv '{pid_file_path}.new' '{pid_file_path}'\nexec sleep 5"
        ),
    );

    DetachedDaemon(daemon).launch().unwrap();

    // A system may check a new executable before its first run, for longer than `PATIENCE`.
    let deadline = Instant::now() + Duration::from_secs(40);
    while !pid_file.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let pid: libc::pid_t = std::fs::read_to_string(&pid_file)
        .expect("the daemon ran")
        .trim()
        .parse()
        .unwrap();
    // SAFETY: `getsid` takes a pid and touches no memory.
    let (session, ours) = unsafe { (libc::getsid(pid), libc::getsid(0)) };
    // SAFETY: `kill` takes a pid and a signal; the pid is the process this test started.
    unsafe { libc::kill(pid, libc::SIGKILL) };

    assert_eq!(session, pid, "the daemon leads its own session");
    assert_ne!(session, ours);
}

#[test]
fn dropping_a_client_closes_its_connection() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::connect(&socket, &Idle::default(), PATIENCE).unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();

    drop(client);

    assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0, "the Daemon saw EOF");
}

/// Never starts anything: the Daemon the tests reach is already listening.
struct Untouched;

impl Launcher for Untouched {
    fn launch(&self) -> io::Result<()> {
        panic!("no daemon should be started");
    }
}

/// A Daemon that greets its one Client and answers its next call with `answer`. Joining it gives
/// the call it was asked.
fn daemon_answering(
    dir: &tempfile::TempDir,
    answer: Result<ServerResult, RpcError>,
) -> (Target, thread::JoinHandle<ClientCall>) {
    let socket = socket_in(dir);
    let listener = UnixListener::bind(&socket).unwrap();
    let daemon = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        let mut next = || {
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            ClientMessage::parse(&line).unwrap()
        };
        let hello = next();
        let greeting = ServerMessage::ok(
            hello.id,
            ServerResult::Hello(HelloResult::ours(test_build_id())),
        );
        writeln!(stream, "{}", serde_json::to_string(&greeting).unwrap()).unwrap();
        let asked = next();
        let answer = match answer {
            Ok(result) => ServerMessage::ok(asked.id, result),
            Err(error) => ServerMessage::error(Some(asked.id), error),
        };
        writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        asked.call
    });
    let target = Target {
        socket,
        launcher: Arc::new(Untouched),
        patience: PATIENCE,
        version: test_build_id(),
    };
    (target, daemon)
}

#[test]
fn sessions_are_listed_by_a_greeted_daemon_for_the_directory_asked() {
    let dir = tempfile::tempdir().unwrap();
    let entry = SessionEntry {
        id: Uuid::new_v4(),
        launch_directory: "/work".into(),
        title: Some("fix the build".into()),
        updated_at: chrono::Utc::now(),
    };
    let (target, daemon) = daemon_answering(&dir, Ok(ServerResult::Sessions(vec![entry.clone()])));

    let listed = Client::list_sessions(&target, Some("/work".into())).unwrap();

    assert_eq!(listed, [entry]);
    assert_eq!(
        daemon.join().unwrap(),
        ClientCall::Sessions(SessionsParams {
            cwd: Some("/work".into())
        })
    );
}

#[test]
fn a_daemon_that_does_not_know_sessions_is_told_to_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (target, _daemon) =
        daemon_answering(&dir, Err(RpcError::MethodNotFound("sessions".into())));

    let error = Client::list_sessions(&target, None).unwrap_err();

    assert_eq!(
        error.to_string(),
        "run /restart in miso to update the daemon"
    );
}

#[test]
fn another_refusal_of_sessions_is_not_taken_for_an_old_daemon() {
    for refusal in [
        RpcError::Server(ServerError::Io {
            message: "the Session store failed".into(),
        }),
        RpcError::InvalidParams("bad cwd".into()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (target, _daemon) = daemon_answering(&dir, Err(refusal.clone()));

        let error = Client::list_sessions(&target, None)
            .unwrap_err()
            .to_string();

        assert!(error.contains(&refusal.to_string()), "{error}");
        assert!(!error.contains("/restart"), "{error}");
    }
}

#[test]
fn a_daemon_lost_while_listing_says_it_could_not_list() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_in(&dir);
    let listener = UnixListener::bind(&socket).unwrap();
    // Greets its Client, reads the question and hangs up without answering.
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let hello = ClientMessage::parse(&line).unwrap();
        let greeting = ServerMessage::ok(
            hello.id,
            ServerResult::Hello(HelloResult::ours(test_build_id())),
        );
        writeln!(stream, "{}", serde_json::to_string(&greeting).unwrap()).unwrap();
        lines.read_line(&mut line).unwrap();
    });
    let target = Target {
        socket,
        launcher: Arc::new(Untouched),
        patience: PATIENCE,
        version: test_build_id(),
    };

    let error = Client::list_sessions(&target, None)
        .unwrap_err()
        .to_string();

    assert!(error.starts_with("could not list the sessions"), "{error}");
    assert!(!error.contains("open"), "{error}");
}

/// A Daemon that greets its one Client and answers its next call with the lines `answer` makes
/// from that call's id, then stays connected until the Client leaves.
fn daemon_writing(
    dir: &tempfile::TempDir,
    answer: impl FnOnce(Uuid) -> Vec<String> + Send + 'static,
) -> Target {
    let socket = socket_in(dir);
    let listener = UnixListener::bind(&socket).unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        let mut next = || {
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            ClientMessage::parse(&line).unwrap()
        };
        let hello = next();
        say(
            &mut stream,
            &ServerMessage::ok(
                hello.id,
                ServerResult::Hello(HelloResult::ours(test_build_id())),
            ),
        );
        for line in answer(next().id) {
            writeln!(stream, "{line}").unwrap();
        }
        let _ = lines.read_line(&mut String::new());
    });
    Target {
        socket,
        launcher: Arc::new(Untouched),
        patience: PATIENCE,
        version: test_build_id(),
    }
}

/// A Daemon at the other end of a UnixStream pair: it greets its one Client, opens
/// `session_id` and attaches it, and hands back the calls it was asked.
fn daemon_on_pair(session_id: Uuid) -> (UnixStream, thread::JoinHandle<Vec<ClientCall>>) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let daemon = thread::spawn(move || {
        let mut lines = BufReader::new(theirs.try_clone().unwrap());
        let mut stream = theirs;
        let mut next = || {
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            ClientMessage::parse(&line).unwrap()
        };
        let mut asked = Vec::new();
        let hello = next();
        say(
            &mut stream,
            &ServerMessage::ok(
                hello.id,
                ServerResult::Hello(HelloResult::ours(test_build_id())),
            ),
        );
        asked.push(hello.call);
        let open = next();
        say(
            &mut stream,
            &ServerMessage::ok(
                open.id,
                ServerResult::Opened(Opened {
                    session_id,
                    origin: test_origin(),
                    catalogs: Box::default(),
                }),
            ),
        );
        asked.push(open.call);
        let attach = next();
        let snapshot = Snapshot::of(0, Session::default(), Vec::new());
        say(
            &mut stream,
            &ServerMessage::ok(attach.id, ServerResult::Snapshot(Box::new(snapshot))),
        );
        asked.push(attach.call);
        let turns = next();
        let ClientCall::Turns(params) = &turns.call else {
            panic!("the root's turns are asked for, got {:?}", turns.call);
        };
        say(
            &mut stream,
            &crate::turns_reply(turns.id, params, 0, &Session::default()),
        );
        asked.push(turns.call);
        // Stay connected until the Client leaves.
        let _ = lines.read_line(&mut String::new());
        asked
    });
    (ours, daemon)
}

#[test]
fn a_session_opens_and_attaches_over_one_end_of_a_stream_pair() {
    let session_id = Uuid::new_v4();
    let (ours, daemon) = daemon_on_pair(session_id);
    let open = OpenParams {
        start: OpenStart::Resume { id: session_id },
        cwd: "/work".into(),
        env: Default::default(),
    };

    let seated = Client::open_session_on_stream(ours, &test_build_id(), &open).unwrap();

    assert_eq!(seated.opened.session_id, session_id);
    assert_eq!(seated.standing, Standing::Same);
    assert_eq!(seated.daemon_version, test_build_id());
    assert_eq!(seated.snapshot.seq, 0);
    // Dropping the Client ends the connection, so the Daemon sees it leave.
    drop(seated);
    let asked = daemon.join().unwrap();
    assert!(
        matches!(
            asked.as_slice(),
            [
                ClientCall::Hello(_),
                ClientCall::Open(_),
                ClientCall::Attach(AttachParams {
                    plan_reviews: false,
                    session_id: attached,
                }),
                ClientCall::Turns(_),
            ] if *attached == session_id
        ),
        "{asked:?}"
    );
}

/// A response to `id` whose result this build cannot read.
fn unreadable_result(id: Uuid) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":"{id}","result":{{"NoSuchResult":1}}}}"#)
}

#[test]
fn an_answer_that_cannot_be_read_fails_the_call_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let target = daemon_writing(&dir, |id| vec![unreadable_result(id)]);
    let open = OpenParams {
        start: OpenStart::Resume { id: Uuid::new_v4() },
        cwd: "/work".into(),
        env: Default::default(),
    };
    let started = Instant::now();

    let error = Client::open_session(&target, &open).err().unwrap();

    assert!(
        started.elapsed() < PATIENCE,
        "waited out the patience: {error}"
    );
    assert!(
        matches!(&error, ConnectError::Open(reason) if reason.contains("NoSuchResult")),
        "{error:?}"
    );
}

#[test]
fn an_unreadable_line_that_is_not_the_answer_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let target = daemon_writing(&dir, |id| {
        let answer = ServerMessage::ok(id, ServerResult::Sessions(Vec::new()));
        vec![
            "not json".into(),
            unreadable_result(Uuid::new_v4()),
            serde_json::to_string(&answer).unwrap(),
        ]
    });

    let listed = Client::list_sessions(&target, None).unwrap();

    assert_eq!(listed, []);
}

#[test]
fn a_session_the_daemon_does_not_have_is_not_found_and_reads_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let missing = RpcError::Server(ServerError::NotFound {
        message: "session 1 not found in project p".into(),
    });
    let (target, _daemon) = daemon_answering(&dir, Err(missing));
    let open = OpenParams {
        start: OpenStart::Resume { id: Uuid::new_v4() },
        cwd: "/work".into(),
        env: Default::default(),
    };

    let error = Client::open_session(&target, &open).err().unwrap();

    assert!(matches!(error, ConnectError::NotFound(_)), "{error:?}");
    assert_eq!(
        error.to_string(),
        "could not open the session: session 1 not found in project p"
    );
}

/// Runs `receiving.recv()` on a thread, handing the answer back with the receiver.
fn waiting(mut receiving: Receiving) -> mpsc::Receiver<(Option<Inbound>, Receiving)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let got = receiving.recv();
        let _ = tx.send((got, receiving));
    });
    rx
}

fn closed_message(session_id: Uuid) -> ServerMessage {
    ServerMessage::SessionUpdate {
        session_id,
        update: Update::Closed,
    }
}

fn say(stream: &mut UnixStream, message: &ServerMessage) {
    writeln!(stream, "{}", serde_json::to_string(message).unwrap()).unwrap();
}

/// A connected Client split in two, and the Daemon's end of its socket.
fn split_pair(dir: &tempfile::TempDir) -> (Sending, Receiving, UnixStream) {
    let socket = socket_in(dir);
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::connect(&socket, &Idle::default(), PATIENCE).unwrap();
    let (daemon, _) = listener.accept().unwrap();
    let (sending, receiving) = client.split();
    (sending, receiving, daemon)
}

#[test]
fn a_waiting_receiver_wakes_on_a_message() {
    let dir = tempfile::tempdir().unwrap();
    let (_sending, receiving, mut daemon) = split_pair(&dir);
    let waiter = waiting(receiving);

    say(&mut daemon, &closed_message(Uuid::new_v4()));

    let (got, _) = waiter.recv_timeout(PATIENCE).expect("woke");
    assert!(
        matches!(
            got,
            Some(Inbound::Message(ServerMessage::SessionUpdate {
                update: Update::Closed,
                ..
            }))
        ),
        "{got:?}"
    );
}

#[test]
fn a_waiting_receiver_wakes_on_disconnect_and_then_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (_sending, receiving, daemon) = split_pair(&dir);
    let waiter = waiting(receiving);

    drop(daemon);

    let (got, mut receiving) = waiter.recv_timeout(PATIENCE).expect("woke");
    assert!(matches!(got, Some(Inbound::Disconnected(None))), "{got:?}");
    assert!(receiving.recv().is_none(), "nothing follows Disconnected");
}

#[test]
fn messages_queued_before_a_disconnect_arrive_in_order_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_sending, mut receiving, mut daemon) = split_pair(&dir);
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    for id in ids {
        say(&mut daemon, &closed_message(id));
    }
    drop(daemon);

    let mut got = Vec::new();
    while let Some(inbound) = receiving.recv() {
        got.push(inbound);
    }

    assert!(
        matches!(
            got.as_slice(),
            [
                Inbound::Message(ServerMessage::SessionUpdate { session_id: first, .. }),
                Inbound::Message(ServerMessage::SessionUpdate { session_id: second, .. }),
                Inbound::Disconnected(None),
            ] if [*first, *second] == ids
        ),
        "{got:?}"
    );
}

#[test]
fn sending_works_while_a_receiver_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (sending, receiving, daemon) = split_pair(&dir);
    let waiter = waiting(receiving);
    let request_id = Uuid::new_v4();

    sending.send(&hello(request_id)).unwrap();

    let mut lines = BufReader::new(daemon.try_clone().unwrap());
    let mut line = String::new();
    lines.read_line(&mut line).unwrap();
    assert_eq!(
        Incoming::parse(&line),
        Ok::<_, Fault>(hello(request_id)),
        "the Daemon read what was sent"
    );
    let mut daemon = daemon;
    say(
        &mut daemon,
        &ServerMessage::ok(request_id, ServerResult::Shutdown),
    );
    let (got, _) = waiter.recv_timeout(PATIENCE).expect("woke");
    assert!(matches!(got, Some(Inbound::Message(_))), "{got:?}");
}

#[test]
fn dropping_the_sending_side_releases_the_receiver_and_closes_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (sending, receiving, mut daemon) = split_pair(&dir);
    let clone = sending.clone();
    let waiter = waiting(receiving);
    daemon.set_read_timeout(Some(PATIENCE)).unwrap();

    drop(sending);
    assert!(
        waiter.recv_timeout(Duration::from_millis(50)).is_err(),
        "a clone still holds the connection"
    );
    drop(clone);

    let (got, _) = waiter.recv_timeout(PATIENCE).expect("released");
    assert!(matches!(got, Some(Inbound::Disconnected(_))), "{got:?}");
    assert_eq!(daemon.read(&mut [0; 1]).unwrap(), 0, "the Daemon saw EOF");
}

#[test]
fn sending_after_the_receiver_is_dropped_still_writes() {
    let dir = tempfile::tempdir().unwrap();
    let (sending, receiving, daemon) = split_pair(&dir);
    let request_id = Uuid::new_v4();

    drop(receiving);
    sending.send(&hello(request_id)).unwrap();

    let mut line = String::new();
    BufReader::new(daemon).read_line(&mut line).unwrap();
    assert_eq!(Incoming::parse(&line), Ok::<_, Fault>(hello(request_id)));
}

#[test]
fn lines_sent_from_several_threads_arrive_whole() {
    const THREADS: usize = 4;
    const EACH: usize = 50;
    let dir = tempfile::tempdir().unwrap();
    let (sending, _receiving, daemon) = split_pair(&dir);
    let senders: Vec<_> = (0..THREADS)
        .map(|_| {
            let sending = sending.clone();
            thread::spawn(move || {
                for _ in 0..EACH {
                    sending.send(&hello(Uuid::new_v4())).unwrap();
                }
            })
        })
        .collect();

    let mut lines = BufReader::new(daemon).lines();
    for _ in 0..THREADS * EACH {
        let line = lines.next().unwrap().unwrap();
        assert!(ClientMessage::parse(&line).is_ok(), "torn line: {line}");
    }
    for sender in senders {
        sender.join().unwrap();
    }
}

/// Long enough to outlast any scheduling hiccup, short enough to wait out in a test.
const SHORT_WRITE_TIMEOUT: Duration = Duration::from_millis(100);

/// A split Client that gives up on a write after `SHORT_WRITE_TIMEOUT`, and the Daemon's end.
fn impatient_pair() -> (Sending, Receiving, UnixStream) {
    let (ours, daemon) = UnixStream::pair().unwrap();
    let client = Client::with_write_timeout(ours, SHORT_WRITE_TIMEOUT).unwrap();
    let (sending, receiving) = client.split();
    (sending, receiving, daemon)
}

/// A message no socket buffer holds, so writing it needs a peer that reads.
fn oversized() -> ClientMessage {
    ClientMessage {
        id: Uuid::new_v4(),
        call: ClientCall::Sessions(SessionsParams {
            cwd: Some("x".repeat(16 * 1024 * 1024).into()),
        }),
    }
}

/// Runs `send` on a thread, so that a write that never returns fails the test.
fn sent_within_patience(sending: &Sending, message: ClientMessage) -> io::Result<()> {
    let sending = sending.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(sending.send(&message)));
    rx.recv_timeout(PATIENCE).expect("the send never returned")
}

#[test]
fn a_write_the_daemon_never_reads_fails_and_ends_the_connection() {
    let (sending, receiving, daemon) = impatient_pair();

    sent_within_patience(&sending, oversized()).expect_err("nobody reads");

    let (got, _) = waiting(receiving)
        .recv_timeout(PATIENCE)
        .expect("the reader ended");
    assert!(matches!(got, Some(Inbound::Disconnected(_))), "{got:?}");
    // Nothing more may follow the half-written line.
    let error = sent_within_patience(&sending, hello(Uuid::new_v4())).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe, "{error}");
    drop(daemon);
}

#[test]
fn an_unsplit_clients_failed_write_ends_the_connection_too() {
    let (ours, _daemon) = UnixStream::pair().unwrap();
    let mut client = Client::with_write_timeout(ours, SHORT_WRITE_TIMEOUT).unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let failed = client.send(&oversized()).is_err();
        let _ = tx.send((failed, client));
    });

    let (failed, client) = rx.recv_timeout(PATIENCE).expect("the send never returned");

    assert!(failed);
    let got = wait_for(&client, 1);
    assert!(
        matches!(got.as_slice(), [Inbound::Disconnected(_)]),
        "{got:?}"
    );
}

#[test]
fn the_write_timeout_leaves_an_idle_connection_open() {
    let (sending, receiving, mut daemon) = impatient_pair();
    let waiter = waiting(receiving);

    thread::sleep(SHORT_WRITE_TIMEOUT * 3);
    say(&mut daemon, &closed_message(Uuid::new_v4()));

    let (got, _) = waiter.recv_timeout(PATIENCE).expect("woke");
    assert!(matches!(got, Some(Inbound::Message(_))), "{got:?}");
    sending.send(&hello(Uuid::new_v4())).unwrap();
}

#[test]
fn a_message_that_cannot_be_serialised_leaves_the_connection_open() {
    let (sending, _receiving, daemon) = impatient_pair();
    let not_utf8 = PathBuf::from(OsString::from_vec(vec![0xff]));
    let unserialisable = ClientMessage {
        id: Uuid::new_v4(),
        call: ClientCall::Sessions(SessionsParams {
            cwd: Some(not_utf8),
        }),
    };
    let request_id = Uuid::new_v4();

    sending.send(&unserialisable).unwrap_err();
    sending.send(&hello(request_id)).unwrap();

    let mut line = String::new();
    BufReader::new(daemon).read_line(&mut line).unwrap();
    assert_eq!(Incoming::parse(&line), Ok::<_, Fault>(hello(request_id)));
}

#[test]
fn a_line_over_the_limit_is_refused_and_leaves_the_connection_open() {
    let (ours, daemon) = UnixStream::pair().unwrap();
    let request_id = Uuid::new_v4();
    let fits = serde_json::to_vec(&hello(request_id)).unwrap().len();
    let mut client = Client::with_limits(ours, SHORT_WRITE_TIMEOUT, fits).unwrap();
    let too_long = ClientMessage {
        id: Uuid::new_v4(),
        call: ClientCall::Sessions(SessionsParams {
            cwd: Some("x".repeat(fits).into()),
        }),
    };

    let error = client.send(&too_long).unwrap_err();
    client.send(&hello(request_id)).unwrap();

    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    let mut line = String::new();
    BufReader::new(daemon).read_line(&mut line).unwrap();
    assert_eq!(Incoming::parse(&line), Ok::<_, Fault>(hello(request_id)));
}

#[test]
fn a_connection_the_daemon_already_closed_is_still_taken() {
    let (ours, daemon) = UnixStream::pair().unwrap();
    drop(daemon);

    let client = Client::with_write_timeout(ours, SHORT_WRITE_TIMEOUT).unwrap();

    let got = wait_for(&client, 1);
    assert!(
        matches!(got.as_slice(), [Inbound::Disconnected(None)]),
        "{got:?}"
    );
}
