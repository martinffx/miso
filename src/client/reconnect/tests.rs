use super::*;
use crate::agent::protocol::Action;
use crate::agent::types::Session;
use crate::protocol::{
    BUILD_ID, HelloResult, Incoming, Opened, RequestParams, RpcError, ServerError, Update,
};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};

const PATIENCE: Duration = Duration::from_secs(5);

/// Never starts anything: the fake Daemon is already listening.
struct Never;

impl Launcher for Never {
    fn launch(&self) -> io::Result<()> {
        Err(io::Error::other("the fake daemon is always listening"))
    }
}

/// One connection to the fake Daemon, as its script sees it.
struct Conn {
    lines: BufReader<UnixStream>,
    stream: UnixStream,
    seen: Arc<Mutex<Vec<(usize, ClientMessage)>>>,
    index: usize,
    session_id: Uuid,
}

impl Conn {
    /// The next message from the Client; every one is recorded for the test to assert on.
    fn read(&mut self) -> ClientMessage {
        let mut line = String::new();
        self.lines.read_line(&mut line).unwrap();
        let message = ClientMessage::parse(&line).unwrap_or_else(|fault| panic!("{fault}: {line}"));
        self.seen
            .lock()
            .unwrap()
            .push((self.index, message.clone()));
        message
    }

    fn send(&mut self, message: &ServerMessage) {
        writeln!(self.stream, "{}", serde_json::to_string(message).unwrap()).unwrap();
    }

    fn answer(&mut self, id: Uuid, result: ServerResult) {
        self.send(&ServerMessage::ok(id, result));
    }

    fn accept(&mut self, id: Uuid, seq: u64) {
        self.answer(
            id,
            ServerResult::Reply(Reply::Accepted {
                seqs: seq..=seq,
                outcome: None,
            }),
        );
    }

    /// Reads `hello` and answers it as a Daemon of this build.
    fn greet(&mut self) {
        let hello = self.read();
        self.answer(
            hello.id,
            ServerResult::Hello(HelloResult {
                version: BUILD_ID.into(),
                pid: 1,
            }),
        );
    }

    /// Reads `hello` and refuses it as a Daemon of another build.
    fn refuse_hello(&mut self) {
        let hello = self.read();
        self.send(&ServerMessage::error(
            Some(hello.id),
            RpcError::Server(ServerError::VersionMismatch {
                daemon_version: "0.0.1+newer".into(),
                pid: 77,
            }),
        ));
    }

    fn open(&mut self) {
        let open = self.read();
        self.answer(
            open.id,
            ServerResult::Opened(Opened {
                session_id: self.session_id,
                origin: crate::session_store::test_origin(),
                catalogs: serde_json::Value::Null,
            }),
        );
    }

    fn attach(&mut self) {
        let attach = self.read();
        self.answer(attach.id, ServerResult::Snapshot(Box::new(snapshot())));
    }

    /// Greets, opens and attaches: what every connection starts with.
    fn seat(&mut self) {
        self.greet();
        self.open();
        self.attach();
    }

    /// Keeps the connection open until the Client leaves.
    fn hold(&mut self) {
        let _ = self.lines.read_line(&mut String::new());
    }
}

fn snapshot() -> Snapshot {
    Snapshot {
        seq: 3,
        session: Session::default(),
        live: Vec::new(),
        children: Vec::new(),
    }
}

/// A fake Daemon: calls `script` with the connection's index and the connection, on its own
/// thread, for each connection in turn. Returning from the script drops the connection.
struct FakeDaemon {
    dir: tempfile::TempDir,
    seen: Arc<Mutex<Vec<(usize, ClientMessage)>>>,
    connections: Arc<AtomicUsize>,
    session_id: Uuid,
}

impl FakeDaemon {
    fn start(script: impl Fn(usize, &mut Conn) + Send + Sync + 'static) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("daemon.sock")).unwrap();
        let fake = Self {
            dir,
            seen: Arc::default(),
            connections: Arc::default(),
            session_id: Uuid::new_v4(),
        };
        let (seen, connections, session_id) =
            (fake.seen.clone(), fake.connections.clone(), fake.session_id);
        let script = Arc::new(script);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let index = connections.fetch_add(1, Ordering::SeqCst);
                let (seen, script) = (seen.clone(), script.clone());
                thread::spawn(move || {
                    let mut conn = Conn {
                        lines: BufReader::new(stream.try_clone().unwrap()),
                        stream,
                        seen,
                        index,
                        session_id,
                    };
                    script(index, &mut conn);
                });
            }
        });
        fake
    }

    fn reconnect(&self) -> Reconnect {
        Reconnect {
            socket: self.dir.path().join("daemon.sock"),
            lock: self.dir.path().join("daemon.lock"),
            launcher: Arc::new(Never),
            signaller: Arc::new(OsSignals),
            patience: PATIENCE,
            kill_after: PATIENCE,
            backoff: Backoff {
                first: Duration::from_millis(10),
                cap: Duration::from_millis(40),
            },
        }
    }

    /// A Client of this daemon on its first connection.
    fn client(&self) -> ReconnectingClient {
        let config = self.reconnect();
        let client = Client::connect_greeted(
            &Target {
                socket: config.socket.clone(),
                lock: config.lock.clone(),
                launcher: &Never,
                signaller: &OsSignals,
                patience: PATIENCE,
                kill_after: PATIENCE,
            },
            Connecting::First,
        )
        .unwrap();
        ReconnectingClient::new(client, config).unwrap()
    }

    /// What connection `index` sent, as method names with the request ids.
    fn sent(&self, index: usize) -> Vec<ClientMessage> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(at, _)| *at == index)
            .map(|(_, message)| message.clone())
            .collect()
    }
}

fn open_call() -> ClientMessage {
    ClientMessage {
        id: Uuid::new_v4(),
        call: ClientCall::Open(OpenParams {
            start: OpenStart::New,
            cwd: PathBuf::from("/work"),
            env: BTreeMap::from([("HOME".into(), "/home/me".into())]),
        }),
    }
}

fn attach_call(session_id: Uuid) -> ClientMessage {
    ClientMessage {
        id: Uuid::new_v4(),
        call: ClientCall::Attach(AttachParams {
            session_id,
            since: None,
        }),
    }
}

fn request(session_id: Uuid) -> ClientMessage {
    ClientMessage {
        id: Uuid::new_v4(),
        call: ClientCall::Request(RequestParams {
            session_id,
            action: Action::SetMode("plan".into()),
        }),
    }
}

/// Drains, after `got`, until `done` holds of what has been collected.
fn collect_until(
    client: &ReconnectingClient,
    mut got: Vec<Inbound>,
    done: impl Fn(&[Inbound]) -> bool,
) -> Vec<Inbound> {
    let deadline = Instant::now() + PATIENCE;
    while !done(&got) && Instant::now() < deadline {
        got.extend(client.drain());
        thread::sleep(Duration::from_millis(5));
    }
    got
}

/// One word per item, so a sequence reads at a glance.
fn label(inbound: &Inbound) -> String {
    match inbound {
        Inbound::Message(ServerMessage::Result { id, result }) => match result {
            ServerResult::Opened(_) => "opened".into(),
            ServerResult::Snapshot(_) => "snapshot".into(),
            ServerResult::Reply(_) => format!("reply {id}"),
            other => format!("{other:?}"),
        },
        Inbound::Message(ServerMessage::SessionUpdate { .. }) => "update".into(),
        Inbound::Message(ServerMessage::Error { error, .. }) => format!("error {error}"),
        Inbound::Reconnecting => "reconnecting".into(),
        Inbound::Reconnected(Some(_)) => "reconnected with a snapshot".into(),
        Inbound::Reconnected(None) => "reconnected".into(),
        Inbound::Upgraded => "upgraded".into(),
        Inbound::Lost(reason) => format!("lost: {reason}"),
        Inbound::Malformed(_) => "malformed".into(),
        Inbound::Disconnected(_) => "disconnected".into(),
    }
}

fn labels(got: &[Inbound]) -> Vec<String> {
    got.iter().map(label).collect()
}

/// Opens and attaches, and waits for both answers. Returns what came after them, if the socket
/// has already dropped.
fn open_and_attach(client: &ReconnectingClient, session_id: Uuid) -> Vec<Inbound> {
    client.send(&open_call()).unwrap();
    client.send(&attach_call(session_id)).unwrap();
    let mut got = collect_until(client, Vec::new(), |got| got.len() >= 2);
    let rest = got.split_off(2);
    assert_eq!(labels(&got), ["opened", "snapshot"]);
    rest
}

#[test]
fn a_request_cut_off_by_a_dropped_socket_is_sent_again_with_its_id_and_answered_once() {
    let answered = request(Uuid::nil());
    let cut_off = request(Uuid::nil());
    let (answered_id, cut_off_id) = (answered.id, cut_off.id);
    let fake = FakeDaemon::start(move |index, conn| {
        conn.seat();
        if index == 0 {
            let first = conn.read();
            conn.accept(first.id, 1);
            // The second request is read and the socket dropped before it is answered.
            conn.read();
        } else {
            let again = conn.read();
            conn.accept(again.id, 2);
            conn.hold();
        }
    });
    let client = fake.client();
    let before = open_and_attach(&client, fake.session_id);
    assert!(before.is_empty());

    client.send(&answered).unwrap();
    client.send(&cut_off).unwrap();
    let got = collect_until(&client, Vec::new(), |got| got.len() >= 4);

    assert_eq!(
        labels(&got),
        [
            format!("reply {answered_id}"),
            "reconnecting".into(),
            "reconnected with a snapshot".into(),
            format!("reply {cut_off_id}"),
        ],
        "one reply per request, and the drop between them"
    );
    let second = fake.sent(1);
    let methods: Vec<_> = second.iter().map(|message| &message.call).collect();
    assert!(
        matches!(
            methods.as_slice(),
            [
                ClientCall::Hello(_),
                ClientCall::Open(OpenParams {
                    start: OpenStart::Resume { id },
                    cwd,
                    ..
                }),
                ClientCall::Attach(AttachParams { session_id, .. }),
                ClientCall::Request(_),
            ] if *id == fake.session_id && *session_id == fake.session_id && cwd == &PathBuf::from("/work")
        ),
        "the new connection says hello, resumes the root, attaches, then retries: {methods:?}"
    );
    assert_eq!(
        second[3], cut_off,
        "the retry is the original message, with its Request Id"
    );
}

#[test]
fn a_reply_to_both_the_original_and_the_retry_reaches_the_caller_once() {
    let cut_off = request(Uuid::nil());
    let cut_off_id = cut_off.id;
    let fake = FakeDaemon::start(move |index, conn| {
        conn.seat();
        if index == 0 {
            conn.read();
        } else {
            let again = conn.read();
            conn.accept(again.id, 2);
            conn.accept(again.id, 2);
            // Everything above was sent before this, so reading it means both replies were seen.
            conn.send(&ServerMessage::SessionUpdate {
                session_id: conn.session_id,
                update: Update::Closed,
            });
            conn.hold();
        }
    });
    let client = fake.client();
    assert!(open_and_attach(&client, fake.session_id).is_empty());

    client.send(&cut_off).unwrap();
    let got = collect_until(&client, Vec::new(), |got| {
        got.iter()
            .any(|item| matches!(item, Inbound::Message(ServerMessage::SessionUpdate { .. })))
    });

    assert_eq!(
        labels(&got),
        [
            "reconnecting".to_owned(),
            "reconnected with a snapshot".into(),
            format!("reply {cut_off_id}"),
            "update".into(),
        ]
    );
}

#[test]
fn a_request_sent_while_the_socket_is_down_goes_out_after_the_reconnect() {
    let (drop_first, first_dropped) = mpsc::channel::<()>();
    let (admit_second, second_admitted) = mpsc::channel::<()>();
    let (first_dropped, second_admitted) = (Mutex::new(first_dropped), Mutex::new(second_admitted));
    let fake = FakeDaemon::start(move |index, conn| {
        if index == 0 {
            conn.seat();
            first_dropped.lock().unwrap().recv().unwrap();
        } else {
            // The Daemon is down until the test says it is back.
            second_admitted.lock().unwrap().recv().unwrap();
            conn.seat();
            let sent = conn.read();
            conn.accept(sent.id, 1);
            conn.hold();
        }
    });
    let client = fake.client();
    assert!(open_and_attach(&client, fake.session_id).is_empty());
    let queued = request(fake.session_id);
    let queued_id = queued.id;

    drop_first.send(()).unwrap();
    let got = collect_until(&client, Vec::new(), |got| !got.is_empty());
    assert_eq!(labels(&got), ["reconnecting"]);
    client.send(&queued).unwrap();
    admit_second.send(()).unwrap();
    let got = collect_until(&client, Vec::new(), |got| got.len() >= 2);

    assert_eq!(
        labels(&got),
        [
            "reconnected with a snapshot".to_owned(),
            format!("reply {queued_id}")
        ]
    );
    assert_eq!(
        fake.sent(1).last(),
        Some(&queued),
        "sent once, after the root was seated again"
    );
}

#[test]
fn a_reconnect_that_finds_another_build_stops_for_good() {
    let fake = FakeDaemon::start(|index, conn| {
        if index == 0 {
            conn.seat();
        } else {
            conn.refuse_hello();
            conn.hold();
        }
    });
    let client = fake.client();
    let got = open_and_attach(&client, fake.session_id);
    let got = collect_until(&client, got, |got| got.len() >= 2);
    // Long enough for several more attempts at the 10 to 40 ms backoff, were it retrying.
    thread::sleep(Duration::from_millis(300));

    assert_eq!(labels(&got), ["reconnecting", "upgraded"]);
    assert_eq!(
        fake.connections.load(Ordering::SeqCst),
        2,
        "no attempt after the upgrade"
    );
    assert_eq!(client.drain().count(), 0);
    let error = client.send(&request(fake.session_id)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
}

#[test]
fn a_daemon_that_will_not_seat_the_client_again_is_a_loss_not_a_loop() {
    let fake = FakeDaemon::start(|index, conn| {
        if index == 0 {
            conn.seat();
        } else {
            conn.greet();
            let open = conn.read();
            conn.send(&ServerMessage::error(
                Some(open.id),
                RpcError::Server(ServerError::NotFound {
                    message: "no such Session".into(),
                }),
            ));
            conn.hold();
        }
    });
    let client = fake.client();
    let got = open_and_attach(&client, fake.session_id);
    let got = collect_until(&client, got, |got| got.len() >= 2);
    thread::sleep(Duration::from_millis(200));

    assert_eq!(
        labels(&got),
        [
            "reconnecting",
            "lost: the daemon would not reopen the session: no such Session"
        ]
    );
    assert_eq!(fake.connections.load(Ordering::SeqCst), 2);
}

#[test]
fn a_reconnect_that_finds_no_daemon_listening_is_lost_and_starts_none() {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let fake = FakeDaemon::start(move |_, conn| {
        conn.seat();
        // Hold until the test has taken the socket away, then drop the connection.
        let _ = released.lock().unwrap().recv();
    });
    let client = fake.client();
    let got = open_and_attach(&client, fake.session_id);
    assert!(got.is_empty());

    std::fs::remove_file(fake.dir.path().join("daemon.sock")).unwrap();
    release.send(()).unwrap();
    let got = collect_until(&client, got, |got| got.len() >= 2);
    // Long enough for several more attempts at the 10 to 40 ms backoff, were it retrying.
    thread::sleep(Duration::from_millis(300));

    assert_eq!(
        labels(&got),
        ["reconnecting", "lost: the daemon stopped; run miso again"]
    );
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    assert_eq!(client.drain().count(), 0);
}

#[test]
fn it_keeps_dialling_while_a_listening_daemon_drops_the_handshake() {
    let fake = FakeDaemon::start(|index, conn| match index {
        0 => conn.seat(),
        // The next two attempts are cut off in the handshake.
        1 | 2 => {}
        _ => {
            conn.seat();
            conn.hold();
        }
    });
    let client = fake.client();
    let got = open_and_attach(&client, fake.session_id);
    let got = collect_until(&client, got, |got| got.len() >= 2);

    assert_eq!(
        labels(&got),
        ["reconnecting", "reconnected with a snapshot"]
    );
    assert_eq!(fake.connections.load(Ordering::SeqCst), 4);
}

#[test]
fn a_clear_moves_the_root_that_a_reconnect_resumes() {
    let new_root = Uuid::new_v4();
    let clear = request(Uuid::nil());
    let clear_id = clear.id;
    let fake = FakeDaemon::start(move |index, conn| {
        if index == 0 {
            conn.seat();
            let sent = conn.read();
            conn.answer(
                sent.id,
                ServerResult::Reply(Reply::Accepted {
                    seqs: std::ops::RangeInclusive::new(1, 0),
                    outcome: Some(Outcome::NewSession {
                        session_id: Some(new_root),
                    }),
                }),
            );
        } else {
            conn.seat();
            conn.hold();
        }
    });
    let client = fake.client();
    assert!(open_and_attach(&client, fake.session_id).is_empty());

    client.send(&clear).unwrap();
    let got = collect_until(&client, Vec::new(), |got| got.len() >= 3);

    assert_eq!(
        labels(&got),
        [
            format!("reply {clear_id}"),
            "reconnecting".to_owned(),
            "reconnected with a snapshot".into()
        ]
    );
    assert!(
        matches!(
            fake.sent(1).get(1).map(|message| &message.call),
            Some(ClientCall::Open(OpenParams {
                start: OpenStart::Resume { id },
                ..
            })) if *id == new_root
        ),
        "{:?}",
        fake.sent(1)
    );
}

#[test]
fn dropping_the_client_closes_the_socket_and_stops_the_dialling() {
    let fake = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.hold();
    });
    let client = fake.client();
    open_and_attach(&client, fake.session_id);

    drop(client);
    thread::sleep(Duration::from_millis(200));

    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
}
