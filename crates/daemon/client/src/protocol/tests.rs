use super::message::{FilesParams, GitParams, ShutdownParams};
use super::*;
use crate::protocol::test_build_id;
use miso_core::file_search::FileReference;
use miso_core::git_snapshot::GitSnapshot;
use miso_core::mcp_permissions::McpRules;
use miso_core::protocol::{Action, Outcome, Reply, RequestId};
use miso_core::session_log::ListedSession;
use miso_core::session_log::LogLine;
use miso_core::types::LiveChange;
use miso_core::types::Session;
use miso_core::types::event::LiveDelta;
use miso_session::test_origin;
use semver::Version;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
use uuid::Uuid;

mod plan;
mod shutdown;

type ClientReader = Reader<DuplexStream, ClientMessage>;

fn client_pipe() -> (DuplexStream, ClientReader) {
    let (near, far) = duplex(64 * 1024);
    (near, Reader::new(far))
}

fn version(text: &str) -> Version {
    text.parse().unwrap()
}

fn message(call: ClientCall) -> ClientMessage {
    ClientMessage {
        id: Uuid::new_v4(),
        call,
    }
}

fn hello() -> ClientMessage {
    message(ClientCall::Hello(HelloParams::ours(test_build_id())))
}

fn a_line() -> LogLine {
    LogLine {
        seq: 3,
        at: chrono::Utc::now(),
        request_id: Some(Uuid::new_v4()),
        event: miso_core::types::event::SessionEvent::TurnRemoved {
            turn_id: Uuid::new_v4(),
        },
        end: true,
    }
}

/// Everything but the Session's value compares by what it writes: `LiveChange` and `Session`
/// are not comparable.
fn wire(message: &impl serde::Serialize) -> Value {
    serde_json::to_value(message).unwrap()
}

#[tokio::test]
async fn every_client_message_round_trips_through_the_codec() {
    let session_id = Uuid::new_v4();
    let messages = [
        hello(),
        message(ClientCall::Open(OpenParams {
            start: OpenStart::New,
            cwd: "/work".into(),
            env: BTreeMap::from([("HOME".into(), "/home/me".into())]),
        })),
        message(ClientCall::Open(OpenParams {
            start: OpenStart::Resume { id: session_id },
            cwd: "/work".into(),
            env: BTreeMap::new(),
        })),
        message(ClientCall::Open(OpenParams {
            start: OpenStart::Empty { id: session_id },
            cwd: "/work".into(),
            env: BTreeMap::new(),
        })),
        message(ClientCall::Open(OpenParams {
            start: OpenStart::Continue,
            cwd: "/work".into(),
            env: BTreeMap::new(),
        })),
        message(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id,
        })),
        message(ClientCall::Request(RequestParams {
            session_id,
            action: Action::Cancel {
                turn_id: Uuid::new_v4(),
            },
        })),
        message(ClientCall::Request(RequestParams {
            session_id,
            action: Action::SetMode("plan".into()),
        })),
        message(ClientCall::Files(FilesParams { session_id })),
        message(ClientCall::Git(GitParams { session_id })),
        message(ClientCall::Shutdown(ShutdownParams::default())),
        message(ClientCall::Sessions(SessionsParams {
            cwd: Some("/work".into()),
        })),
        message(ClientCall::Sessions(SessionsParams { cwd: None })),
    ];
    let (near, far) = duplex(1 << 20);
    let mut writer = Writer::new(near);
    for sent in &messages {
        writer.send(sent).await.unwrap();
    }
    drop(writer);
    let mut reader = ClientReader::new(far);
    for sent in messages {
        assert_eq!(reader.next().await.unwrap().unwrap().unwrap(), sent);
    }
    assert!(reader.next().await.unwrap().is_none());
}

fn live_changes() -> Vec<LiveChange> {
    vec![LiveChange::Mode("plan".into()), LiveChange::Error(None)]
}

#[test]
fn acp_snapshots_and_updates_agree_on_the_binding_and_live_models() {
    use miso_core::types::{RuntimeCapabilities, apply_decider};
    use std::sync::Arc;
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.bind_acp(
            miso_core::config::ProviderId::new("cursor").unwrap(),
            "conversation".to_owned().try_into().unwrap(),
        )
    })
    .unwrap();
    let caps = Arc::new(RuntimeCapabilities {
        models: vec!["advertised".into()],
        ..Default::default()
    });
    let change = LiveChange::RuntimeCapabilities(Some(caps.clone()));
    let changed = session.apply_live(&change);
    let child = ChildSnapshot::of(session.id(), 3, changed.clone(), changed.live());
    let snapshot = Snapshot::of(2, changed.clone(), vec![child]);
    let line = wire(&snapshot);
    assert!(!line["session"].to_string().contains("advertised"));
    let decoded: Snapshot = serde_json::from_value(line).unwrap();
    for (saved, changes) in [
        (&decoded.session, &decoded.live),
        (&decoded.children[0].session, &decoded.children[0].live),
    ] {
        assert_eq!(saved.runtime(), changed.runtime());
        assert!(saved.live().runtime_capabilities().is_none());
        let current = changes
            .iter()
            .fold(saved.clone(), |session, change| session.apply_live(change));
        assert_eq!(current.live().runtime_capabilities(), Some(&caps));
        assert!(
            current
                .apply_live(&LiveChange::RuntimeCapabilities(None))
                .live()
                .runtime_capabilities()
                .is_none()
        );
    }
}

fn server_messages() -> Vec<ServerMessage> {
    let id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    let child = Session::default();
    let results = vec![
        ServerResult::Hello(HelloResult::ours(test_build_id())),
        ServerResult::Opened(Opened {
            session_id,
            origin: test_origin(),
            catalogs: Box::default(),
        }),
        ServerResult::Snapshot(Box::new(Snapshot {
            seq: 7,
            session: Session::default(),
            live: live_changes(),
            context_breakdown: None,
            children: vec![ChildSnapshot {
                session_id: child.id(),
                seq: 2,
                session: child,
                live: Vec::new(),
                provider_pause: None,
                context_breakdown: None,
            }],
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        })),
        ServerResult::Snapshot(Box::new(Snapshot {
            sandbox: Some(SandboxStatus::On(SandboxBackend::Seatbelt)),
            ..Snapshot::of(1, Session::default(), Vec::new())
        })),
        ServerResult::Shutdown,
        ServerResult::Stopping { unfinished: 0 },
        ServerResult::Stopping { unfinished: 3 },
        ServerResult::Reply(Reply::Accepted {
            seqs: 4..=6,
            outcome: Some(Outcome::NewSession { session_id: None }),
        }),
        ServerResult::Reply(Reply::Failed {
            message: "disk full".into(),
        }),
        ServerResult::Files(vec![FileReference::from_path("src/main.rs")]),
        ServerResult::Git(None),
        ServerResult::Git(Some(GitSnapshot::NoBranch)),
        ServerResult::Git(Some(GitSnapshot::branch("main", Some((3, 1))))),
        ServerResult::Git(Some(GitSnapshot::branch("main", None))),
        ServerResult::Sessions(Vec::new()),
        ServerResult::Sessions(vec![
            SessionEntry {
                id: Uuid::new_v4(),
                launch_directory: "/work".into(),
                title: Some("fix the build".into()),
                updated_at: chrono::Utc::now(),
            },
            SessionEntry {
                id: Uuid::new_v4(),
                launch_directory: "/work/app".into(),
                title: None,
                updated_at: chrono::Utc::now(),
            },
        ]),
    ];
    let errors = [
        RpcError::Parse("eof".into()),
        RpcError::InvalidRequest("no id".into()),
        RpcError::MethodNotFound("explode".into()),
        RpcError::InvalidParams("missing field".into()),
        RpcError::Server(ServerError::NotFound {
            message: "no Session 4c1 in this Project".into(),
        }),
        RpcError::Server(ServerError::Corrupt {
            message: "the Session Log is corrupt".into(),
        }),
        RpcError::Server(ServerError::Io {
            message: "the Session store failed".into(),
        }),
        RpcError::Server(ServerError::NotLive),
    ];
    let updates = [
        Update::Committed {
            lines: vec![a_line()],
        },
        Update::Delta {
            after_seq: 3,
            delta: LiveDelta::TextChunk {
                item_id: Uuid::new_v4(),
                text: "hi".into(),
            },
        },
        Update::Live {
            after_seq: 3,
            change: LiveChange::Mode("code".into()),
        },
        Update::Live {
            after_seq: 3,
            change: LiveChange::RuntimeCapabilities(Some(Default::default())),
        },
        Update::Live {
            after_seq: 3,
            change: LiveChange::RuntimeCapabilities(None),
        },
        Update::Closed,
        Update::Lagged,
    ];
    results
        .into_iter()
        .map(|result| ServerMessage::ok(id, result))
        .chain(
            errors
                .into_iter()
                .map(|e| ServerMessage::error(Some(id), e)),
        )
        .chain([ServerMessage::error(None, RpcError::Parse("x".into()))])
        .chain(
            updates
                .into_iter()
                .map(|update| ServerMessage::SessionUpdate { session_id, update }),
        )
        .chain([ServerMessage::DaemonStopped])
        .collect()
}

#[tokio::test]
async fn every_server_message_round_trips_through_the_codec() {
    let messages = server_messages();
    let (near, far) = duplex(1 << 20);
    let mut writer = Writer::new(near);
    for sent in &messages {
        writer.send(sent).await.unwrap();
    }
    drop(writer);
    let mut reader = Reader::<_, ServerMessage>::new(far);
    for sent in messages {
        let got = reader.next().await.unwrap().unwrap().unwrap();
        assert_eq!(wire(&got), wire(&sent));
    }
    assert!(reader.next().await.unwrap().is_none());
}

#[tokio::test]
async fn a_line_over_the_limit_is_refused_before_any_of_it_is_written() {
    let message = ServerMessage::error(None, RpcError::Parse("x".repeat(100)));
    let length = serde_json::to_vec(&message).unwrap().len();
    let (near, far) = duplex(4096);

    let mut writer = Writer::with_max_line(near, length - 1);
    let refused = writer.send(&message).await;
    drop(writer);

    assert!(matches!(refused, Err(SendError::TooLong)), "{refused:?}");
    let mut reader = Reader::<_, ServerMessage>::with_max_line(far, length);
    assert!(
        reader.next().await.unwrap().is_none(),
        "nothing was written"
    );
}

/// The limit counts a line without its newline, as the reader does.
#[tokio::test]
async fn a_line_of_exactly_the_limit_is_written_and_read() {
    let message = ServerMessage::error(None, RpcError::Parse("x".repeat(100)));
    let length = serde_json::to_vec(&message).unwrap().len();
    let (near, far) = duplex(4096);

    Writer::with_max_line(near, length)
        .send(&message)
        .await
        .unwrap();

    let mut reader = Reader::<_, ServerMessage>::with_max_line(far, length);
    let got = reader.next().await.unwrap().unwrap().unwrap();
    assert_eq!(wire(&got), wire(&message));
}

/// `params` and `result` are read from their own text, so escapes and `null` must survive it.
#[test]
fn escaped_and_null_payloads_parse_as_before() {
    let id = Uuid::new_v4();
    let file = "a \"quoted\"\\\n\u{1F980} name";
    let sent = ServerMessage::ok(
        id,
        ServerResult::Files(vec![FileReference::from_path(file)]),
    );
    let read = ServerMessage::parse(&serde_json::to_string(&sent).unwrap()).unwrap();
    assert_eq!(wire(&read), wire(&sent));

    let null_result = json!({"jsonrpc": "2.0", "id": id, "result": null}).to_string();
    let fault = ServerMessage::parse(&null_result).unwrap_err();
    assert_eq!(fault.id, Some(id));
    assert!(matches!(fault.error, RpcError::InvalidRequest(_)));

    let null_params =
        json!({"jsonrpc": "2.0", "method": "session/update", "params": null}).to_string();
    let fault = ServerMessage::parse(&null_params).unwrap_err();
    assert!(matches!(fault.error, RpcError::InvalidParams(_)));
}

#[tokio::test]
async fn a_parse_error_gets_a_json_rpc_error_and_the_stream_stays_usable() {
    let (mut near, mut reader) = client_pipe();
    let good = hello();
    near.write_all(b"this is not json\n").await.unwrap();
    near.write_all(b"\n").await.unwrap();
    near.write_all(&serde_json::to_vec(&good).unwrap())
        .await
        .unwrap();
    near.write_all(b"\n").await.unwrap();

    let fault = reader.next().await.unwrap().unwrap().unwrap_err();
    assert_eq!(fault.id, None);
    assert!(matches!(fault.error, RpcError::Parse(_)));
    let reply = wire(&ServerMessage::from(fault));
    assert_eq!(reply["error"]["code"], -32700);
    assert_eq!(reply["id"], Value::Null);

    // A blank line is not JSON either.
    let blank = reader.next().await.unwrap().unwrap().unwrap_err();
    assert!(matches!(blank.error, RpcError::Parse(_)));
    assert_eq!(reader.next().await.unwrap().unwrap().unwrap(), good);
}

async fn fault_for(line: Value) -> Fault {
    let (mut near, mut reader) = client_pipe();
    near.write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    let fault = reader.next().await.unwrap().unwrap().unwrap_err();
    // Whatever the fault, the next message still arrives.
    let good = hello();
    near.write_all(&serde_json::to_vec(&good).unwrap())
        .await
        .unwrap();
    near.write_all(b"\n").await.unwrap();
    assert_eq!(reader.next().await.unwrap().unwrap().unwrap(), good);
    fault
}

#[tokio::test]
async fn invalid_params_name_the_request_and_keep_the_stream_usable() {
    let id = Uuid::new_v4();
    let fault = fault_for(json!({
        "jsonrpc": "2.0", "id": id, "method": "attach", "params": {"session_id": 1}
    }))
    .await;
    assert_eq!(fault.id, Some(id));
    assert!(matches!(fault.error, RpcError::InvalidParams(_)));
    let reply = wire(&ServerMessage::from(fault));
    assert_eq!(reply["error"]["code"], -32602);
    assert_eq!(reply["id"], json!(id));
}

#[tokio::test]
async fn an_unknown_action_is_invalid_params() {
    let fault = fault_for(json!({
        "jsonrpc": "2.0", "id": Uuid::new_v4(), "method": "request",
        "params": {"session_id": Uuid::new_v4(), "action": {"Explode": {}}}
    }))
    .await;
    assert!(matches!(fault.error, RpcError::InvalidParams(_)));
}

#[test]
fn oversized_piped_text_is_refused_when_the_message_is_decoded() {
    let limit = miso_core::input_limits::MAX_PIPED_TEXT_BYTES;
    let submit = |bytes: usize| {
        json!({
            "jsonrpc": "2.0", "id": Uuid::new_v4(), "method": "request",
            "params": {"session_id": Uuid::new_v4(), "action": {"SubmitPiped": {
                "submission_id": Uuid::new_v4(), "text": "review", "piped": "a".repeat(bytes)
            }}}
        })
        .to_string()
    };
    assert!(ClientMessage::parse(&submit(limit)).is_ok());
    let fault = ClientMessage::parse(&submit(limit + 1)).unwrap_err();
    assert!(matches!(fault.error, RpcError::InvalidParams(_)));
}

#[tokio::test]
async fn missing_params_are_invalid_params() {
    let id = Uuid::new_v4();
    let fault = fault_for(json!({"jsonrpc": "2.0", "id": id, "method": "git"})).await;
    assert_eq!(fault.id, Some(id));
    assert!(matches!(fault.error, RpcError::InvalidParams(_)));
}

#[tokio::test]
async fn an_unknown_method_is_method_not_found() {
    let id = Uuid::new_v4();
    let fault =
        fault_for(json!({"jsonrpc": "2.0", "id": id, "method": "explode", "params": {}})).await;
    assert_eq!(fault.id, Some(id));
    assert_eq!(fault.error, RpcError::MethodNotFound("explode".into()));
    assert_eq!(wire(&ServerMessage::from(fault))["error"]["code"], -32601);
}

#[test]
fn a_field_this_build_does_not_know_is_ignored() {
    let id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    let hello = ClientMessage::parse(
        &json!({
            "jsonrpc": "2.0", "id": id, "method": "hello", "later": [1],
            "params": {"version": "9.0.0", "min_supported": "1.0.0", "features": ["more"]},
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        hello,
        ClientMessage {
            id,
            call: ClientCall::Hello(HelloParams {
                version: version("9.0.0"),
                min_supported: version("1.0.0"),
            }),
        }
    );

    let result = ServerMessage::parse(
        &json!({
            "jsonrpc": "2.0", "id": id, "later": 1,
            "result": {"Hello": {"version": "9.0.0", "min_supported": "1.0.0", "uptime": 3}},
        })
        .to_string(),
    )
    .unwrap();
    assert!(matches!(
        result,
        ServerMessage::Result {
            result: ServerResult::Hello(HelloResult { .. }),
            ..
        }
    ));

    let update = ServerMessage::parse(
        &json!({
            "jsonrpc": "2.0", "method": "session/update", "later": 1,
            "params": {"session_id": session_id, "update": {"Delta": {
                "after_seq": 2, "seen": true,
                "delta": {"TextChunk": {"item_id": Uuid::nil(), "text": "x", "later": 1}},
            }}, "also": 1},
        })
        .to_string(),
    );
    assert!(update.is_ok(), "{update:?}");
}

#[tokio::test]
async fn a_message_that_is_not_json_rpc_2_is_an_invalid_request() {
    let id = Uuid::new_v4();
    let wrong_version = fault_for(json!({"jsonrpc": "1.0", "id": id, "method": "git"})).await;
    assert_eq!(wrong_version.id, Some(id));
    let no_id = fault_for(json!({"jsonrpc": "2.0", "method": "git", "params": {}})).await;
    let not_an_object = fault_for(json!([1, 2])).await;
    let not_a_uuid = fault_for(json!({"jsonrpc": "2.0", "id": 7, "method": "git"})).await;
    for fault in [wrong_version, no_id, not_an_object, not_a_uuid] {
        assert!(
            matches!(fault.error, RpcError::InvalidRequest(_)),
            "{fault:?}"
        );
        assert_eq!(wire(&ServerMessage::from(fault))["error"]["code"], -32600);
    }
}

#[tokio::test]
async fn a_line_that_is_not_utf8_ends_the_connection() {
    let (mut near, mut reader) = client_pipe();
    near.write_all(&[0xff, 0xfe, b'\n']).await.unwrap();
    assert!(reader.next().await.is_err());
}

#[tokio::test]
async fn the_client_reads_a_malformed_server_line_as_a_fault() {
    let (mut near, far) = duplex(4096);
    let mut reader = Reader::<_, ServerMessage>::new(far);
    let id = Uuid::new_v4();
    for line in [
        json!({"jsonrpc": "2.0", "id": id}),
        json!({"jsonrpc": "2.0", "id": id, "result": {"Teleport": {}}}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"session_id": id, "update": "Haunted"}}),
        json!({"jsonrpc": "2.0", "method": "elsewhere", "params": {}}),
    ] {
        near.write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        assert!(reader.next().await.unwrap().unwrap().is_err(), "{line}");
    }
    let ok = ServerMessage::ok(id, ServerResult::Shutdown);
    near.write_all(format!("{}\n", wire(&ok)).as_bytes())
        .await
        .unwrap();
    assert!(reader.next().await.unwrap().unwrap().is_ok());
}

/// A newer Daemon's refusal still reaches the caller: it names the request and is not a `Fault`.
#[test]
fn an_error_this_build_does_not_know_is_read_as_other() {
    let id = Uuid::new_v4();
    for error in [
        json!({"code": 1, "message": "unheard of"}),
        json!({"code": -32000, "message": "unheard of", "data": {"Exhausted": {"message": "x"}}}),
        json!({"code": -32000, "message": "unheard of", "data": "Frozen"}),
        json!({"code": -32000, "message": "unheard of"}),
        json!({"code": -32000, "message": "unheard of", "data": null}),
    ] {
        let line = json!({"jsonrpc": "2.0", "id": id, "error": error}).to_string();

        let message = ServerMessage::parse(&line).unwrap();

        let ServerMessage::Error {
            id: named,
            error: read,
        } = &message
        else {
            panic!("expected an error, got {message:?}");
        };
        assert_eq!(*named, Some(id), "{line}");
        assert_eq!(read.to_string(), "unheard of");
        let sent_on = json!({"code": error["code"], "message": "unheard of"});
        assert_eq!(wire(&message)["error"], sent_on, "{line}");
    }
}

#[test]
fn messages_use_the_documented_json_rpc_shapes() {
    let id = RequestId::nil();
    let session_id = Uuid::nil();
    assert_eq!(
        wire(&ClientMessage {
            id,
            call: ClientCall::Request(RequestParams {
                session_id,
                action: Action::SetMode("plan".into()),
            }),
        }),
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "request",
            "params": {"session_id": session_id, "action": {"SetMode": "plan"}},
        })
    );
    assert_eq!(
        wire(&ServerMessage::SessionUpdate {
            session_id,
            update: Update::Lagged,
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"session_id": session_id, "update": "Lagged"},
        })
    );
}

#[test]
fn the_method_list_matches_the_calls() {
    let id = Uuid::nil();
    let calls = [
        ClientCall::Hello(HelloParams::ours(test_build_id())),
        ClientCall::Open(OpenParams {
            start: OpenStart::New,
            cwd: "/".into(),
            env: BTreeMap::new(),
        }),
        ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: id,
        }),
        ClientCall::Request(RequestParams {
            session_id: id,
            action: Action::SetMode(String::new()),
        }),
        ClientCall::Files(FilesParams { session_id: id }),
        ClientCall::Git(GitParams { session_id: id }),
        ClientCall::Shutdown(ShutdownParams::default()),
        ClientCall::Sessions(SessionsParams { cwd: None }),
    ];
    for call in calls {
        let line = serde_json::to_string(&ClientMessage {
            id,
            call: call.clone(),
        })
        .unwrap();
        assert_eq!(ClientMessage::parse(&line).unwrap().call, call, "{line}");
    }
}

#[test]
fn sessions_takes_an_optional_directory_and_ignores_what_it_does_not_know() {
    let id = RequestId::nil();
    let parse = |params: Value| {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "sessions", "params": params});
        ClientMessage::parse(&line.to_string()).unwrap().call
    };

    assert_eq!(
        parse(json!({})),
        ClientCall::Sessions(SessionsParams { cwd: None })
    );
    assert_eq!(
        parse(json!({"cwd": "/work", "later": 1})),
        ClientCall::Sessions(SessionsParams {
            cwd: Some("/work".into())
        })
    );
}

fn listed(title: Option<&str>, directory: impl Into<std::path::PathBuf>) -> ListedSession {
    ListedSession {
        id: Uuid::new_v4(),
        launch_directory: directory.into(),
        title: title.map(str::to_owned),
        updated_at: chrono::Utc::now(),
    }
}

#[test]
fn a_title_over_the_bound_is_cut_on_a_character_and_marked() {
    let long = "é".repeat(1000);
    let entry = SessionEntry::from_listed(listed(Some(&long), "/work")).unwrap();

    let title = entry.title.unwrap();

    assert_eq!(title, format!("{}…", "é".repeat(256)));
    let exact = "x".repeat(256);
    let entry = SessionEntry::from_listed(listed(Some(&exact), "/work")).unwrap();
    assert_eq!(
        entry.title,
        Some(exact),
        "a title at the bound is kept whole"
    );
}

#[test]
fn a_session_whose_directory_json_cannot_carry_is_left_out() {
    use std::os::unix::ffi::OsStrExt;
    let odd = std::path::Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff"));

    assert_eq!(SessionEntry::from_listed(listed(None, odd)), None);
}

/// The one exchange read across versions: a Client of any version must read a daemon's answer
/// and a daemon must read any Client's `hello`. These literals change only with a decision.
#[test]
fn the_hello_request_and_its_answer_are_pinned() {
    let id = "00000000-0000-0000-0000-000000000001";
    let hello = r#"{"jsonrpc":"2.0","id":"00000000-0000-0000-0000-000000000001","method":"hello","params":{"version":"0.1.0+abc","min_supported":"0.1.0"}}"#;
    let sent = ClientMessage {
        id: id.parse().unwrap(),
        call: ClientCall::Hello(HelloParams {
            version: version("0.1.0+abc"),
            min_supported: version("0.1.0"),
        }),
    };
    assert_eq!(serde_json::to_string(&sent).unwrap(), hello);
    assert_eq!(ClientMessage::parse(hello).unwrap(), sent);

    let answer = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {"Hello": {"version": "0.1.0+abc", "min_supported": "0.1.0"}},
    });
    let answered = ServerMessage::ok(
        id.parse().unwrap(),
        ServerResult::Hello(HelloResult {
            version: version("0.1.0+abc"),
            min_supported: version("0.1.0"),
        }),
    );
    assert_eq!(wire(&answered), answer);
    let ServerMessage::Result {
        result: ServerResult::Hello(read),
        ..
    } = ServerMessage::parse(&answer.to_string()).unwrap()
    else {
        panic!("expected a hello result");
    };
    assert_eq!(
        read,
        HelloResult {
            version: version("0.1.0+abc"),
            min_supported: version("0.1.0"),
        }
    );
}

#[test]
fn a_hello_without_a_minimum_supports_everything() {
    let hello = ClientMessage::parse(
        r#"{"jsonrpc":"2.0","id":"00000000-0000-0000-0000-000000000001","method":"hello","params":{"version":"0.1.0"}}"#,
    )
    .unwrap();

    let ClientCall::Hello(params) = hello.call else {
        panic!("expected a hello");
    };
    assert_eq!(params.min_supported, version("0.0.0"));
}

#[test]
fn opened_catalogs_with_skills_agents_and_rules_round_trip() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join(".agents/skills/review");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Review code\nargument-hint: <path>\nuser-invocable: false\n---\nBody",
    )
    .unwrap();
    let agents = root.path().join(".miso/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("auditor.md"),
        "---\ndescription: Audits\ncolor: red\nmodel: openrouter/some/model\ntools: [read]\n---\nAudit it.",
    )
    .unwrap();
    let catalogs = Catalogs {
        skills: miso_core::skills::SkillCatalog::discover(
            None,
            root.path(),
            None,
            &miso_core::config::ToolLimits::default(),
        ),
        agents: miso_core::definitions::AgentCatalog::load(
            &root.path().join("miso.toml"),
            root.path(),
            &miso_core::config::ProviderTable::built_in(),
        ),
        permissions: miso_core::shell_permissions::PermissionsOverview::new(
            &["cargo test *".to_owned()],
            "/home/me/miso.toml".into(),
            vec!["/data".into()],
        )
        .with_config_mcp(&McpRules::lenient(vec![
            "docs/*".to_owned(),
            "not a rule".to_owned(),
        ])),
        ..Catalogs::default()
    };
    assert_eq!(
        catalogs.permissions.config_mcp.len(),
        1,
        "an invalid Config MCP Rule is skipped, as the Agent skips it"
    );
    assert!(catalogs.skills.get("review").is_some());
    assert!(catalogs.agents.get("auditor").is_some());
    let opened = Opened {
        session_id: Uuid::new_v4(),
        origin: test_origin(),
        catalogs: Box::new(catalogs),
    };

    let wire = serde_json::to_string(&opened).unwrap();

    assert_eq!(serde_json::from_str::<Opened>(&wire).unwrap(), opened);

    let mut previous = serde_json::to_value(&opened).unwrap();
    assert!(
        previous["catalogs"]["skills"]["skills"]["review"]
            .as_object_mut()
            .unwrap()
            .remove("source")
            .is_some()
    );
    let old: Opened = serde_json::from_value(previous).unwrap();
    assert_eq!(
        old.catalogs.skills.get("review").unwrap().source(),
        &miso_core::skills::SkillSource::User(None)
    );
}

#[test]
fn an_overview_without_mcp_rules_still_decodes() {
    let overview = miso_core::shell_permissions::PermissionsOverview::new(
        &["cargo test *".to_owned()],
        "/home/me/miso.toml".into(),
        vec!["/data".into()],
    );
    let mut wire = serde_json::to_value(&overview).unwrap();
    // What a build that predates MCP sends: the same object without the field.
    assert!(wire.as_object_mut().unwrap().remove("config_mcp").is_some());

    let decoded: miso_core::shell_permissions::PermissionsOverview =
        serde_json::from_value(wire).unwrap();

    assert_eq!(decoded, overview);
    assert!(decoded.config_mcp.is_empty());
}

#[test]
fn catalogs_carry_the_sandbox_status_over_the_wire() {
    for sandbox in [
        SandboxStatus::On(SandboxBackend::Seatbelt),
        SandboxStatus::On(SandboxBackend::Bubblewrap),
        SandboxStatus::Unavailable("bwrap was not found on PATH".into()),
        SandboxStatus::Off,
    ] {
        let catalogs = Catalogs {
            sandbox,
            ..Catalogs::default()
        };

        let wire = serde_json::to_string(&catalogs).unwrap();

        assert_eq!(serde_json::from_str::<Catalogs>(&wire).unwrap(), catalogs);
    }
}

#[test]
fn an_older_daemons_prompt_status_reads_as_on() {
    let status: SandboxStatus =
        serde_json::from_value(serde_json::json!({"Prompt": "Seatbelt"})).unwrap();

    assert_eq!(status, SandboxStatus::On(SandboxBackend::Seatbelt));
}

#[test]
fn catalogs_from_an_older_daemon_without_a_sandbox_status_read_as_off() {
    let mut wire = serde_json::to_value(Catalogs {
        sandbox: SandboxStatus::On(SandboxBackend::Seatbelt),
        ..Catalogs::default()
    })
    .unwrap();
    wire.as_object_mut().unwrap().remove("sandbox").unwrap();

    let catalogs: Catalogs = serde_json::from_value(wire).unwrap();

    assert_eq!(catalogs.sandbox, SandboxStatus::Off);
}

#[test]
fn a_directory_trust_setting_is_pinned_on_the_wire() {
    use miso_core::config::{DirectoryTrust, Setting, TrustKey};
    let setting = Setting::ProjectTrust(
        TrustKey::new(std::path::Path::new("/work/app")).unwrap(),
        DirectoryTrust::Untrusted,
    );

    let wire = serde_json::to_value(&setting).unwrap();

    assert_eq!(wire, json!({"ProjectTrust": ["/work/app", "untrusted"]}));
    assert_eq!(serde_json::from_value::<Setting>(wire).unwrap(), setting);
    assert!(
        serde_json::from_value::<Setting>(json!({"ProjectTrust": ["app", "trusted"]})).is_err()
    );
}

#[test]
fn a_config_state_from_an_older_daemon_without_projects_still_decodes() {
    use miso_core::config::{ConfigState, DirectoryTrust, TrustKey};
    let mut state = ConfigState::for_test(Default::default(), std::path::Path::new("/m.toml"));
    let key = TrustKey::new(std::path::Path::new("/work/app")).unwrap();
    std::sync::Arc::make_mut(&mut state.saved)
        .projects
        .insert(key.clone(), DirectoryTrust::Trusted);

    let mut wire = serde_json::to_value(&state).unwrap();
    assert_eq!(wire["saved"]["projects"], json!({"/work/app": "trusted"}));
    wire["saved"].as_object_mut().unwrap().remove("projects");

    let decoded: ConfigState = serde_json::from_value(wire).unwrap();
    assert!(decoded.saved.projects.is_empty());
}

#[test]
fn this_build_is_at_or_above_its_own_minimum_supported() {
    let ours = HelloParams::ours(test_build_id());

    assert_ne!(
        ours.min_supported.cmp_precedence(&ours.version),
        std::cmp::Ordering::Greater
    );
}

#[test]
fn auto_approval_action_and_rejection_round_trip() {
    let id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    for enabled in [true, false] {
        let call = ClientCall::Request(RequestParams {
            session_id,
            action: Action::SetAutoApproval(enabled),
        });
        let line = serde_json::to_string(&ClientMessage {
            id,
            call: call.clone(),
        })
        .unwrap();
        assert_eq!(ClientMessage::parse(&line).unwrap().call, call, "{line}");
    }

    let rejected = ServerMessage::ok(
        id,
        ServerResult::Reply(Reply::Rejected {
            reason: miso_core::protocol::Rejection::AutoApprovalUnavailable(
                "set decision_model to use auto approval".into(),
            ),
        }),
    );
    let line = serde_json::to_string(&rejected).unwrap();
    assert_eq!(wire(&ServerMessage::parse(&line).unwrap()), wire(&rejected));
}

/// A Daemon that predates the field sends none, and a root without one adds nothing to the line.
#[test]
fn a_snapshot_without_a_sandbox_status_omits_the_field_and_reads_back_without_one() {
    let line = serde_json::to_value(Snapshot::of(0, Session::default(), Vec::new())).unwrap();

    assert!(line.get("sandbox").is_none(), "{line}");
    let read: Snapshot = serde_json::from_value(line).unwrap();
    assert_eq!(read.sandbox, None);
}

/// What a Daemon that predates a start answers it with: a refusal that names the request, so the
/// Client that sent it stops waiting and does not take the Daemon for lost.
#[test]
fn an_open_with_an_unknown_start_is_refused_as_invalid_params() {
    let id = Uuid::new_v4();
    let line = format!(
        r#"{{"jsonrpc":"2.0","id":"{id}","method":"open","params":{{"start":{{"Later":{{}}}},"cwd":"/work","env":{{}}}}}}"#
    );

    let fault = ClientMessage::parse(&line).unwrap_err();

    assert_eq!(fault.id, Some(id));
    assert!(matches!(fault.error, RpcError::InvalidParams(_)), "{fault}");
}
