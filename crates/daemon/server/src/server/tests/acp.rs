use super::*;
use miso_core::config::SettingKey;

#[tokio::test]
async fn acp_disconnecting_during_startup_reaps_the_unbound_process() {
    disconnect_during_startup(Startup::Open).await;
}

#[tokio::test]
async fn acp_disconnecting_after_a_pipelined_call_abandons_startup() {
    disconnect_during_startup(Startup::PipelinedOpen).await;
}

#[tokio::test]
async fn acp_disconnecting_during_clear_abandons_startup() {
    disconnect_during_startup(Startup::Clear).await;
}

#[tokio::test]
async fn deliberate_stop_notifies_a_client_during_stalled_acp_open() {
    disconnect_during_startup(Startup::DeliberateStop).await;
}

enum Startup {
    DeliberateStop,
    Open,
    PipelinedOpen,
    Clear,
}

async fn disconnect_during_startup(start: Startup) {
    let f = Fixture::new(instant("native")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut c = f.connect_to(server.clone(), 1 << 20);
    c.hello().await;
    let open = ClientCall::Open(OpenParams {
        start: OpenStart::New,
        cwd: f.launch(),
        env: BTreeMap::from([("SHELL".into(), "/bin/sh".into())]),
    });
    let opening = match start {
        Startup::Clear => ClientCall::Request(RequestParams {
            session_id: c.open(OpenStart::New).await,
            action: submission("/clear"),
        }),
        Startup::Open | Startup::PipelinedOpen | Startup::DeliberateStop => open.clone(),
    };
    let config: miso_core::config::Config = toml::from_str(
        r#"
        model = "script/default"
        [providers.script]
        type = "acp"
        command = "/bin/sh"
        args = ["hung.sh"]
        "#,
    )
    .unwrap();
    f.providers.reload(&config);
    let owner = f.registry.config_owner_for_test();
    let mut defaults = (*owner.follow().current().saved).clone();
    defaults.model = config.model;
    owner.save(SettingKey::Model, |_, _| Ok(defaults));
    std::fs::write(
        f.launch().join("hung.sh"),
        r#"
echo $$ > pid
while IFS= read -r line; do
    echo "$line" >> sent
    /bin/sleep 15
done
"#,
    )
    .unwrap();
    c.send(Uuid::new_v4(), opening).await;
    eventually("CLI sees initialize", || f.launch().join("sent").exists()).await;
    if matches!(start, Startup::PipelinedOpen) {
        c.send(
            Uuid::new_v4(),
            ClientCall::Hello(HelloParams::ours(test_build_id())),
        )
        .await;
    }
    let pid = std::fs::read_to_string(f.launch().join("pid")).unwrap();
    if matches!(start, Startup::DeliberateStop) {
        server.announce_stop();
        let notice = tokio::time::timeout(Duration::from_secs(2), c.read())
            .await
            .expect("a hung CLI cannot delay the stop notice");
        assert!(matches!(notice, ServerMessage::DaemonStopped));
        assert!(!c.served.is_finished());
        c.served.abort();
        assert!(c.served.await.unwrap_err().is_cancelled());
    } else {
        drop((c.writer, c.reader));
        tokio::time::timeout(Duration::from_secs(3), c.served)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    eventually("the CLI exits", || {
        !std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    })
    .await;
    assert!(
        !std::fs::read_to_string(f.launch().join("sent"))
            .unwrap()
            .contains("session/prompt")
    );
    if matches!(start, Startup::DeliberateStop) {
        return;
    }
    std::fs::write(
        f.launch().join("hung.sh"),
        r#"
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | /usr/bin/sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
      *'"session/new"'*) result='{"sessionId":"external"}' ;;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done
"#,
    )
    .unwrap();
    let mut fresh = f.connect();
    fresh.hello().await;
    let opening_id = Uuid::new_v4();
    fresh.send(opening_id, open).await;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for id in [first, second] {
        fresh
            .send(id, ClientCall::Hello(HelloParams::ours(test_build_id())))
            .await;
    }
    assert!(
        matches!(fresh.recv().await, (Some(id), Ok(ServerResult::Opened(_))) if id == opening_id)
    );
    for expected in [first, second] {
        assert!(
            matches!(fresh.recv().await, (Some(id), Ok(ServerResult::Hello(_))) if id == expected)
        );
    }
    drop(fresh);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_moves_only_the_caller_and_only_after_the_cli_confirms_the_model() {
    use miso_core::config::{ModelId, Setting};
    let f = Fixture::new(instant("native")).await;
    let (mut caller, original) = f.open(OpenStart::New).await;
    let (mut other, _) = f.open(OpenStart::Resume { id: original }).await;
    let table = r#"[providers.script]
type = "acp"
command = "/bin/sh"
args = ["pick.sh"]
[providers.locked]
url = "https://locked.example.com/v1"
endpoint = "responses"
credential = "MISO_TEST_MISSING_LOCKED_KEY""#;
    let config: miso_core::config::Config = toml::from_str(table).unwrap();
    let original_default = f.registry.config_state_for_test().effective_model();
    let mut config = config;
    config.model = original_default.clone();
    std::fs::write(
        &f.registry.config_state_for_test().path,
        format!("model = \"{original_default}\"\n{table}"),
    )
    .unwrap();
    f.registry.apply_reload(f.reloaded(config)).await.unwrap();
    std::fs::write(f.launch().join("pick.sh"), r#"
while IFS= read -r line; do
    echo "$line" >> requests
    id=$(printf '%s\n' "$line" | /usr/bin/sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
      *'"session/new"'*) result='{"sessionId":"external","configOptions":[{"id":"picker","name":"Models","category":"model","type":"select","currentValue":"one","options":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}]}' ;;
      *'"session/set_config_option"'*) result='{"configOptions":[{"id":"picker","name":"Models","category":"model","type":"select","currentValue":"two","options":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}]}' ;;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done
"#).unwrap();
    let model = |id: &str| id.parse::<ModelId>().unwrap();
    let bad = caller
        .request(original, Action::SetModel(model("script/missing")))
        .await;
    assert!(
        matches!(&bad, Reply::Failed { message } if message.contains("advertise")),
        "{bad:?}"
    );
    assert_eq!(
        outcome(&caller.submit(original, "still here").await),
        Some(&Outcome::UserTurn)
    );
    let req = Uuid::new_v4();
    let pick = Action::SetModel(model("script/two"));
    let reply = caller.request_with(req, original, pick.clone()).await;
    let Some(Outcome::NewSession {
        session_id: Some(next),
    }) = outcome(&reply)
    else {
        panic!("{reply:?}")
    };
    assert_ne!(*next, original);
    assert_eq!(caller.request_with(req, original, pick).await, reply);
    let probe = f.probe(*next).await;
    until_session(&probe, |s| s.settings().model == model("script/two")).await;
    assert_eq!(
        f.registry.config_state_for_test().effective_model(),
        original_default
    );
    assert_eq!(
        outcome(&other.submit(original, "keep working").await),
        Some(&Outcome::UserTurn)
    );
    let rejected = caller
        .request(*next, Action::SetModel(model("script/one")))
        .await;
    assert!(
        matches!(&rejected, Reply::Failed { message } if message.contains("confirm")),
        "{rejected:?}"
    );
    let invalid = caller
        .request(*next, Action::SetModel(model("script/unknown")))
        .await;
    assert!(
        matches!(&invalid, Reply::Failed { message } if message.contains("advertise")),
        "{invalid:?}"
    );
    let saved = caller
        .request(
            *next,
            Action::SetSetting(Setting::Model(model("script/two"))),
        )
        .await;
    assert!(matches!(saved, Reply::Accepted { .. }), "{saved:?}");
    eventually("save confirmed model", || {
        f.registry.config_state_for_test().effective_model() == model("script/two")
    })
    .await;
    let locked = caller
        .request(*next, Action::SetModel(model("locked/one")))
        .await;
    assert!(
        matches!(&locked, Reply::Failed { message } if message.contains("MISO_TEST_MISSING_LOCKED_KEY")),
        "{locked:?}"
    );
    assert_eq!(
        outcome(&caller.submit(*next, "still on the CLI").await),
        Some(&Outcome::UserTurn)
    );
    f.registry
        .apply_reload(f.reloaded(Default::default()))
        .await
        .unwrap();
    let after_reload = caller
        .request(*next, Action::SetModel(model("script/one")))
        .await;
    assert!(
        matches!(after_reload, Reply::Failed { .. }),
        "{after_reload:?}"
    );
    let native = caller
        .request(*next, Action::SetModel(model("gone/missing")))
        .await;
    assert!(matches!(native, Reply::Failed { .. }), "{native:?}");
    until_session(&probe, |s| s.settings().model == model("script/two")).await;
    let sent = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert_eq!(sent.matches("session/new").count(), 2, "{sent}");
    assert_eq!(
        sent.matches("session/set_config_option").count(),
        2,
        "{sent}"
    );
    drop(probe);
    caller.leave().await;
    other.leave().await;
    f.settle().await;
}

pub(super) async fn delegating_main() -> Fixture {
    let f = Fixture::new(instant("local answer")).await;
    let config: miso_core::config::Config = toml::from_str(
        r#"
        model = "script/default"
        [providers.script]
        type = "acp"
        command = "/usr/bin/python3"
        args = ["-u", "delegate.py"]
        "#,
    )
    .unwrap();
    f.providers.reload(&config);
    let owner = f.registry.config_owner_for_test();
    let mut defaults = (*owner.follow().current().saved).clone();
    defaults.model = config.model;
    owner.save(SettingKey::Model, |_, _| Ok(defaults));
    let agents = f.launch().join(".miso/agents");
    std::fs::create_dir_all(&agents).unwrap();
    for (name, settings) in [
        ("restricted", "model: script/default\ntools: [read_file]"),
        ("external", "model: script/default"),
        ("local", "model: openai/default"),
    ] {
        std::fs::write(
            agents.join(format!("{name}.md")),
            format!("---\ndescription: Check work\n{settings}\n---\nInspect the task."),
        )
        .unwrap();
    }
    // Speak MCP directly to the private socket. The separate binary test drives the stdio relay.
    std::fs::write(f.launch().join("delegate.py"), r#"
import json, socket, sys
from pathlib import Path
def send(r):
    io.write((json.dumps(dict(jsonrpc="2.0", **r)) + "\n").encode())
    if "id" in r:
        return json.loads(io.readline())["result"]
def call(i, args, fails=False, name="subagent"):
    r = send(dict(id=i, method="tools/call", params=dict(name=name, arguments=args)))
    assert r.get("isError",False) == fails
    return r["content"][0]["text"]
def start(agent):
    return dict(action="start", agent=agent, prompt="Inspect", description="Check")
for line in sys.stdin:
    frame = json.loads(line)
    if "method" not in frame:
        continue
    op = frame["method"]
    if op == "initialize":
        result = dict(protocolVersion=1,agentCapabilities=dict(loadSession=True))
    elif op in ("session/new", "session/load"):
        servers = frame["params"]["mcpServers"]
        if servers:
            relay = servers[0]
            s = socket.socket(socket.AF_UNIX)
            s.connect(relay["args"][1])
            s.sendall(relay["env"][0]["value"].encode())
            io = s.makefile("rwb", buffering=0)
            send(dict(id=1,method="initialize",params=dict(protocolVersion="2025-03-26",capabilities={},clientInfo=dict(name="test",version="1"))))
            send(dict(method="notifications/initialized"))
            send(dict(id=2,method="tools/list"))
        result = dict(sessionId="conversation")
    elif op == "session/prompt":
        frame_id = frame["id"]
        text = frame["params"]["prompt"][0]["text"]
        if not servers:
            Path("child-started").touch()
            if not Path("delivery").exists() or Path("stop").exists():
                continue
            import time
            while not Path("release-child").exists():
                time.sleep(.01)
            print(json.dumps(dict(jsonrpc="2.0", method="session/update", params=dict(sessionId="conversation",update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text",text="external report"))))))
        elif text == "seed":
            Path("delivery").touch()
        elif text in ("busy", "idle", "stop", "stop-result", "close", "cancel"):
            Path("delivery").touch()
            Path(text).touch()
            for i, name in enumerate(["external", "local"], 3):
                call(i, start(name))
            if text in ("busy", "stop","stop-result"):
                import time
                while not Path("release-main").exists():
                    time.sleep(.01)
                if text in ("stop","stop-result"):
                    continue
        elif Path("delivery").exists():
            with Path("deliveries").open("a") as out:
                print(json.dumps(text),file=out)
            if Path("close").exists() or Path("cancel").exists():
                params = dict(sessionId="conversation", toolCall=dict(toolCallId="waiting",title="Review"),options=[dict(optionId="yes",kind="allow_once", name="Run")])
                print(json.dumps(dict(jsonrpc="2.0",id=83,method="session/request_permission",params=params)))
                continue
        elif not Path("receipt").exists():
            print(json.dumps(dict(jsonrpc="2.0",method="session/update",params=dict(sessionId="conversation",update=dict(sessionUpdate="tool_call",toolCallId="trace",title="Report",status="in_progress")))))
            call(3, dict(action="start"), True)
            call(4, start("restricted"), True)
            assert not Path("child-started").exists()
            child = json.loads(call(5, start("external")))
            Path("receipt").write_text(child["agent_id"])
            print(json.dumps(dict(jsonrpc="2.0",method="session/update",params=dict(sessionId="conversation",update=dict(sessionUpdate="tool_call_update",toolCallId="trace",status="completed")))))
            native = json.loads(call(6, start("local")))
            assert native["agent_id"] != child["agent_id"]
            assert json.loads(call(7, dict(action="message",agent_id=child["agent_id"],prompt="Follow up")))["status"] == "steered"
            assert json.loads(call(8, dict(action="stop",agent_id=child["agent_id"])))["status"] == "stopping"
        else:
            call(3, dict(action="stop",agent_id=Path("receipt").read_text()), True)
            Path("foreign-refused").touch()
        result = dict(stopReason="end_turn")
    elif op == "session/cancel":
        if Path("delivery").exists():
            print(json.dumps(dict(jsonrpc="2.0",id=frame_id,result=dict(stopReason="cancelled"))))
        continue
    else:
        raise Exception(op)
    print(json.dumps(dict(jsonrpc="2.0", id=frame["id"], result=result)))
"#).unwrap();
    f
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_main_continues_a_native_child_and_accepts_a_direct_followup_after_reopening() {
    use miso_core::types::{ResultDeliveryState, Turn};

    let received = |session: &miso_core::types::Session, count: usize| {
        let accepted = session.turns().iter().filter_map(|t| match &**t {
            Turn::DelegatedResult(r)
                if r.attribution().delivery == ResultDeliveryState::Accepted =>
            {
                Some(r)
            }
            _ => None,
        });
        accepted.count() == count && !session.has_work_to_stop()
    };
    let f = delegating_main().await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let main = f.probe(id).await;
    client.submit(id, "seed").await;
    until_session(&main, |s| s.turns().len() == 2 && !s.has_work_to_stop()).await;
    let child =
        following::seed_open_child(&main, miso_core::types::CallSettings::on_openai().model);
    drop(main);
    client.leave().await;
    eventually("Main closes", || f.roots().is_empty()).await;

    let (client, _) = f.open(OpenStart::Resume { id }).await;
    let main = f.probe(id).await;
    until_session(&main, |s| received(s, 1)).await;
    let deliveries = f.launch().join("deliveries");
    let first = std::fs::read_to_string(&deliveries).unwrap();
    assert_eq!(first.lines().count(), 1);
    assert!(
        first.contains("local answer") && first.contains("assignment 0"),
        "{first}"
    );
    drop(main);
    client.leave().await;
    eventually("Main closes", || f.roots().is_empty()).await;

    let (mut client, _) = f.open(OpenStart::Resume { id }).await;
    let main = f.probe(id).await;
    let reply = client.submit(child, "inspect again").await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    until_session(&main, |s| received(s, 2)).await;
    let text = std::fs::read_to_string(deliveries).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert_eq!(text.matches("assignment 0").count(), 1);
    assert_eq!(text.matches("assignment 1").count(), 1);
    assert_eq!(text.matches(&child.to_string()).count(), 2);
    drop(main);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_reopening_delivers_an_already_imported_result_once() {
    use miso_core::types::RunOutcome;
    use miso_session::{LiveSession, StartupSessionMode};

    let f = delegating_main().await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let main = f.probe(id).await;
    client.submit(id, "seed").await;
    until_session(&main, |s| s.turns().len() == 2 && !s.has_work_to_stop()).await;
    let child_id =
        following::seed_open_child(&main, miso_core::types::CallSettings::on_openai().model);
    let store = main.store();
    drop(main);
    client.leave().await;
    eventually("Main closes", || f.roots().is_empty()).await;

    // Crash window after importing the result but before sending the automatic prompt.
    let mut child = LiveSession::reopen_child(store.clone(), id, child_id).unwrap();
    child.change(|draft| {
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "saved report".into(),
                })
            })
            .unwrap()
    });
    let mut root = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    root.change(|d| d.apply_certain_decider(|s| s.import_child_result(child.session())));
    child.close().await.unwrap();
    root.close().await.unwrap();

    for _ in 0..2 {
        let (client, _) = f.open(OpenStart::Resume { id }).await;
        let main = f.probe(id).await;
        until_session(&main, |s| s.turns().len() == 4 && !s.has_work_to_stop()).await;
        drop(main);
        client.leave().await;
        eventually("Main closes", || f.roots().is_empty()).await;
        let prompts = std::fs::read_to_string(f.launch().join("deliveries")).unwrap();
        assert_eq!(prompts.lines().count(), 1);
        assert!(prompts.contains("saved report"), "{prompts}");
    }
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_close_or_cancel_during_result_delivery_keeps_the_later_result_pending() {
    use crate::test_support::until_session;
    use miso_core::types::{ResultDeliveryState, Turn};
    for mode in ["close", "cancel"] {
        let f = delegating_main().await;
        let (mut client, id) = f.open(OpenStart::New).await;
        let main = f.probe(id).await;
        client.submit(id, mode).await;
        until_session(&main, |s| {
            s.has_submitting_child_results() && !s.live().external_permissions().is_empty()
        })
        .await;
        std::fs::write(f.launch().join("release-child"), "").unwrap();
        let busy = until_session(&main, |s| s.has_pending_child_results()).await;
        if mode == "cancel" {
            let reply = client
                .request(
                    id,
                    Action::Cancel {
                        turn_id: busy.current_turn_id(),
                    },
                )
                .await;
            assert!(matches!(reply, Reply::Accepted { .. }));
            until_session(&main, |s| s.last_turn_interrupted()).await;
        }
        drop(main);
        client.leave().await;
        eventually("the parked Main closes", || f.roots().is_empty()).await;
        let (resumed, _) = f.open(OpenStart::Resume { id }).await;
        let main = f.probe(id).await;
        let root = until_session(&main, |s| s.last_turn_interrupted()).await;
        let deliveries: Vec<_> = root
            .turns()
            .iter()
            .filter_map(|t| match &**t {
                Turn::DelegatedResult(result) => Some(result.attribution().delivery),
                _ => None,
            })
            .collect();
        assert_eq!(
            deliveries,
            [
                ResultDeliveryState::Interrupted,
                ResultDeliveryState::Pending
            ]
        );
        let text = std::fs::read_to_string(f.launch().join("deliveries")).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("local answer"));
        assert!(!text.contains("external report"));
        drop(main);
        resumed.leave().await;
        f.settle().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_main_and_its_external_child_load_through_turns_while_both_prompts_run() {
    use miso_core::types::{LiveChange, SessionRuntime, Turn};
    let f = delegating_main().await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let main = f.probe(id).await;
    client.submit(id, "busy").await;
    let store = main.store();
    until_session(&main, |s| {
        store.children(id).unwrap().len() == 2 && s.has_pending_child_results()
    })
    .await;
    let child = main.feed().children().sessions();
    let child = child
        .iter()
        .find(|child| !child.session.runtime().is_native())
        .expect("the external child runs")
        .session
        .id();
    client.attach_snapshot(id).await;

    for session in [id, child] {
        let reply = client.turns(session, super::turns::LAST).await;

        assert_eq!(reply.state.session.id(), session);
        assert!(matches!(
            reply.state.session.runtime(),
            SessionRuntime::Acp { .. }
        ));
        assert!(
            reply
                .state
                .live
                .iter()
                .any(|change| matches!(change, LiveChange::RuntimeCapabilities(Some(_)))),
            "{:?}",
            reply.state.live
        );
        assert!(
            reply.turns.iter().any(|turn| matches!(
                turn.whole(),
                Some(Turn::Assistant(assistant)) if assistant.ended_at().is_none()
            )),
            "{:?}",
            reply.turns
        );
    }

    std::fs::write(f.launch().join("release-child"), "").unwrap();
    until_session(&main, |s| s.turns().len() == 4).await;
    std::fs::write(f.launch().join("release-main"), "").unwrap();
    until_session(&main, |s| {
        !s.has_pending_child_results()
            && !s.has_submitting_child_results()
            && !s.has_work_to_stop()
            && !main.feed().children().any_open()
    })
    .await;
    drop(main);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_results_wait_for_busy_main_and_wake_an_idle_one_once() {
    use crate::test_support::until_session;
    use miso_core::types::{ResultDeliveryState, Turn};
    for mode in ["busy", "idle", "stop", "stop-result"] {
        let f = delegating_main().await;
        let (mut client, id) = f.open(OpenStart::New).await;
        let main = f.probe(id).await;
        client.submit(id, mode).await;
        let deliveries = f.launch().join("deliveries");
        let store = main.store();
        let root = until_session(&main, |s| {
            store.children(id).unwrap().len() == 2
                && if mode == "idle" {
                    s.turns().len() == 4 && !s.has_active_assistant_turn()
                } else {
                    s.has_pending_child_results() && s.has_active_assistant_turn()
                }
        })
        .await;
        if mode.starts_with("stop") {
            let busy = if mode == "stop-result" {
                let seen = root.current_turn_id();
                std::fs::write(f.launch().join("release-child"), "").unwrap();
                until_session(&main, |s| s.turns().len() == 4).await;
                seen
            } else {
                root.turns()[1].id()
            };
            std::fs::write(f.launch().join("release-main"), "").unwrap();
            let reply = client.request(id, Action::Cancel { turn_id: busy }).await;
            assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
            until_session(&main, |s| {
                s.last_turn_interrupted()
                    && !s.has_work_to_stop()
                    && !main.feed().children().any_open()
            })
            .await;
            assert!(!deliveries.exists());
            if mode == "stop-result" {
                let held = crate::test_support::snapshot(&main).await;
                assert!(held.has_pending_child_results());
                assert!(!held.has_work_to_wake(std::iter::empty()));
            }
            client.submit(id, "continue explicitly").await;
        } else {
            assert!(!root.has_submitting_child_results());
            std::fs::write(f.launch().join("release-child"), "").unwrap();
            if mode == "busy" {
                until_session(&main, |s| s.turns().len() == 4).await;
                assert!(!deliveries.exists());
                std::fs::write(f.launch().join("release-main"), "").unwrap();
            }
        }
        let root = until_session(&main, |s| {
            !s.has_pending_child_results()
                && !s.has_submitting_child_results()
                && !s.has_work_to_stop()
                && !main.feed().children().any_open()
        })
        .await;
        let text = std::fs::read_to_string(deliveries).unwrap();
        let results: Vec<_> = root
            .turns()
            .iter()
            .filter_map(|t| match &**t {
                Turn::DelegatedResult(result) => Some(result.attribution()),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(text.lines().count(), if mode == "idle" { 2 } else { 1 });
        for result in results {
            assert_eq!(result.delivery, ResultDeliveryState::Accepted);
            assert_eq!(
                text.matches(&result.child_session_id.to_string()).count(),
                1
            );
        }
        assert_eq!(text.matches("local answer").count(), 1);
        assert!(text.contains("assignment 0"));
        if mode.starts_with("stop") {
            if mode == "stop-result" {
                assert_eq!(text.matches("external report").count(), 1);
            }
            assert!(text.contains("continue explicitly"));
            let stale = client
                .request(
                    id,
                    Action::Cancel {
                        turn_id: root.turns()[1].id(),
                    },
                )
                .await;
            assert!(matches!(
                stale,
                Reply::Rejected {
                    reason: miso_core::types::event::Rejection::TurnMoved
                }
            ));
        } else {
            assert_eq!(text.matches("external report").count(), 1);
            assert!(text.find("local answer") < text.find("external report"));
        }
        drop(main);
        client.leave().await;
        f.settle().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_main_uses_real_mcp_calls_for_session_scoped_delegation() {
    use crate::test_support::until_session;
    let f = delegating_main().await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let main = f.probe(id).await;
    client.submit(id, "delegate").await;
    let root = until_session(&main, |s| {
        s.turns().len() >= 2 && !s.has_work_to_stop() && !main.feed().children().any_open()
    })
    .await;
    let children = main.store().children(id).unwrap();
    assert_eq!(children.len(), 2, "{:?}", root.live().error());
    let receipt: Uuid = std::fs::read_to_string(f.launch().join("receipt"))
        .unwrap()
        .parse()
        .unwrap();
    let child = main.store().read_child(id, receipt).unwrap().session;
    let assistant = root.turns()[1].as_assistant().unwrap();
    let calls: Vec<_> = assistant
        .items()
        .iter()
        .filter_map(|item| match &**item {
            miso_core::types::Item::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[0].result().unwrap().code(), Some("invalid_arguments"));
    assert!(calls[1].model_output().unwrap().contains("cannot enforce"));
    assert!(calls.iter().all(|tool| tool.name() == "subagent"));
    assert_eq!(
        calls[2].call_id(),
        child.delegation().unwrap().spawn_tool_call_id
    );
    assert!(calls.iter().all(|call| call.result().is_some()));
    let (mut other, second) = f.open(OpenStart::New).await;
    let probe = f.probe(second).await;
    other.submit(second, "foreign target").await;
    let foreign = until_session(&probe, |s| s.turns().len() == 2 && !s.has_work_to_stop()).await;
    assert!(probe.store().children(second).unwrap().is_empty());
    assert!(f.launch().join("foreign-refused").exists());
    assert!(
        foreign.live().error().is_none(),
        "{:?}",
        foreign.live().error()
    );
    drop(probe);
    other.leave().await;
    let stored = main.store();
    drop(main);
    client.leave().await;
    eventually("Delegating Main saved", || f.roots().is_empty()).await;
    let logged = stored.read(id).unwrap().session;
    let turn = logged.turns()[1].as_assistant().unwrap();
    assert_eq!(turn.items(), assistant.items(), "activity replay differs");
    let activity = turn
        .items()
        .iter()
        .find_map(|i| match &**i {
            miso_core::types::Item::External(a) => Some(a),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        activity.status(),
        miso_core::types::ExternalStatus::Completed
    );
    f.settle().await;
}

/// The Update Prompt's "Always update automatically" in a Session on an ACP agent.
#[tokio::test(flavor = "multi_thread")]
async fn the_update_setting_is_saved_from_an_acp_session_or_fails_with_the_reason() {
    use miso_core::config::SelfUpdateSetting;
    use std::os::unix::fs::PermissionsExt;
    let f = delegating_main().await;
    let (mut client, id) = f.open(OpenStart::New).await;
    let config = || f.registry.config_state_for_test();
    let save = |setting| Action::SetSetting(Setting::SelfUpdate(setting));

    let saved = client.request(id, save(SelfUpdateSetting::Auto)).await;

    assert!(matches!(saved, Reply::Accepted { .. }), "{saved:?}");
    assert_eq!(config().saved.update, SelfUpdateSetting::Auto);
    let path = config().path.to_path_buf();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("update = \"auto\""), "{text}");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    let refused = client.request(id, save(SelfUpdateSetting::Off)).await;

    assert!(
        matches!(&refused, Reply::Failed { message } if message.contains("read-only")),
        "{refused:?}"
    );
    assert_eq!(config().saved.update, SelfUpdateSetting::Auto);
    client.leave().await;
    f.settle().await;
}
