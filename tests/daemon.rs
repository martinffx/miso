//! End-to-end smoke tests: the real `miso daemon` binary on a temp runtime directory, driven over
//! its socket by protocol-level Clients (design.md User Stories).
//!
//! The binary has no way to reach a fake model (no endpoint override), so no test here gets an
//! answer from one. Two kinds of test result:
//! - No model needed: the single instance, the version handshake, two Clients on one Session,
//!   `/clear` and a parked call, which a stored Session brings. What the Clients watch for is mode
//!   changes (Live Changes) and the Snapshot, which make no provider call.
//! - A turn in flight: every daemon's provider calls go through the system proxy, which here is
//!   a `HungProxy` that accepts the connection and never answers. The turn is submitted and
//!   stays in flight, which is all the survival and recovery tests need. What needs a streamed
//!   answer (an Assistant Turn recovered as Interrupted) is not covered here.
//!
//! Reading `HTTPS_PROXY` is core reqwest 0.13 behaviour (`auto_sys_proxy` is on by default),
//! not the `system-proxy` feature, which Miso leaves off (Cargo.toml `default-features =
//! false`). It stops working only if someone adds `.no_proxy()` to the provider's client
//! builder (crates/provider/http/src/openai.rs, `build_client`) or a reqwest upgrade changes the default;
//! the tests then fail waiting for the proxy, and the daemon would have sent one request to
//! api.openai.com with the fake key.

#[path = "daemon/acp.rs"]
mod acp;
#[path = "daemon/commands.rs"]
mod commands;
#[path = "daemon/harness.rs"]
mod harness;
#[path = "daemon/stop.rs"]
mod stop;
#[path = "daemon/wake.rs"]
mod wake;

use harness::{Home, session_id};
use miso_core::project::{Project, SessionOrigin};
use miso_core::types::event::SessionDraft;
use miso_core::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Session};
use miso_session::{LiveSession, SessionStore, StartupSessionMode, add_turn};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// A negative assertion waits this long for a message that must not come.
const QUIET: Duration = Duration::from_millis(300);

#[tokio::test]
async fn delegation_relay_maps_stdio_and_exits_on_revocation_even_with_stdin_open() {
    use miso_core::acp::Relay;
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;
    let (relay, mut feed) = miso_tools::listen_for_delegation(
        env!("CARGO_BIN_EXE_miso").into(),
        miso_agent::delegation_definition(&Default::default()),
    )
    .unwrap();
    let mut launch = Command::new(&relay.executable);
    launch
        .arg(Relay::COMMAND)
        .arg(&relay.socket)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let exercise = async {
        let rejected = launch.status().await.unwrap();
        assert!(!rejected.success());
        assert!(!*feed.available.borrow());
        let mut child = launch.env(Relay::KEY, &relay.secret).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"scripted","version":"1"}
        }});
        let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
        for request in [init, ready, list] {
            input
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            if let Some(id) = request.get("id") {
                let line = output
                    .next_line()
                    .await
                    .unwrap()
                    .expect("relay closed early");
                assert!(!line.contains(&relay.secret));
                let frame: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(&frame["id"], id);
                if id == 2 {
                    let tools = frame["result"]["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 1);
                    assert_eq!(tools[0]["name"], "subagent");
                    assert!(
                        tools[0]["description"]
                            .as_str()
                            .unwrap()
                            .contains("general")
                    );
                }
            }
        }
        feed.available.wait_for(|b| *b).await.unwrap();
        drop(relay.lease);
        assert!(child.wait().await.unwrap().success());
        assert!(output.next_line().await.unwrap().is_none());
    };
    tokio::time::timeout(Duration::from_secs(8), exercise)
        .await
        .expect("relay hung");
}

fn set_mode(client: &mut harness::Conn, id: uuid::Uuid, mode: &str) {
    let reply = client.request(id, json!({ "SetMode": mode }));
    assert!(reply.get("Accepted").is_some(), "{reply}");
}

fn is_mode(update: &Value, session: uuid::Uuid, mode: &str) -> bool {
    update["session_id"] == json!(session)
        && update["update"]["Live"]["change"]["Mode"] == json!(mode)
}

#[test]
fn concurrent_starts_give_one_daemon() {
    let home = Home::new();
    let mut daemons: Vec<_> = (0..4).map(|_| home.spawn_daemon()).collect();

    let mut client = home.client();
    client.hello();

    // Three lose the Instance Lock and exit with an error; the winner keeps running.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while daemons.iter_mut().filter_map(|d| d.exited()).count() < 3 {
        assert!(std::time::Instant::now() < deadline, "three daemons exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    for daemon in daemons.iter_mut() {
        if let Some(status) = daemon.exited() {
            assert!(!status.success());
        }
    }
    let exited = daemons.iter_mut().filter_map(|d| d.exited()).count();
    assert_eq!(exited, 3, "one daemon is still up");
    // And it still serves after the losers are gone.
    home.client();
}

#[test]
fn a_daemon_answers_hello_with_its_versions_whatever_the_clients() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    let mut client = harness::Conn::connect_when_up(&home.socket(), &home.diagnostics());

    let greeted = client
        .call(
            "hello",
            json!({ "version": "0.0.0+other", "min_supported": "99.0.0" }),
        )
        .expect("a daemon never refuses hello");

    let hello = &greeted["Hello"];
    let version = hello["version"].as_str().expect("a version");
    assert!(
        version.starts_with(&format!("{}+", env!("CARGO_PKG_VERSION"))),
        "{version}"
    );
    assert!(hello["min_supported"].is_string(), "{hello}");
    client.open_new(&home);
}

#[test]
fn two_clients_on_one_session() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    let mut first = home.client();
    let mut second = home.client();

    let id = first.open_new(&home);
    let opened = second
        .open_resume(&home, id)
        .expect("the second joins the live root");
    assert_eq!(session_id(&opened["Opened"]["session_id"]), id);
    let one = first.attach(id);
    let two = second.attach(id);
    assert_eq!(one["session"]["id"], two["session"]["id"]);

    // Each sees what the other changes.
    set_mode(&mut first, id, "plan");
    first.wait_update(|u| is_mode(u, id, "plan"));
    second.wait_update(|u| is_mode(u, id, "plan"));
    set_mode(&mut second, id, "code");
    first.wait_update(|u| is_mode(u, id, "code"));
    second.wait_update(|u| is_mode(u, id, "code"));
}

#[test]
fn clear_detaches_only_the_caller() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    let mut caller = home.client();
    let mut other = home.client();

    let old = caller.open_new(&home);
    other.open_resume(&home, old).expect("join");
    caller.attach(old);
    other.attach(old);

    // `/clear` seats the caller on a fresh Session and names it in the reply.
    let reply = caller.submit(old, "/clear");
    let new = session_id(&reply["Accepted"]["outcome"]["NewSession"]["session_id"]);
    assert_ne!(new, old);
    // What the caller heard of the old Session while it was attached to it is fair; from the
    // reply on, nothing of it may arrive.
    caller.forget_updates();
    caller.attach(new);

    // The other Client is still on the old Session, which still takes requests.
    set_mode(&mut other, old, "plan");
    other.wait_update(|u| is_mode(u, old, "plan"));
    // The caller left it: it hears nothing of the old Session, and its new one is its own.
    set_mode(&mut caller, new, "plan");
    caller.wait_update(|u| is_mode(u, new, "plan"));
    let heard = caller.updates_within(QUIET);
    assert!(
        heard.iter().all(|u| u["session_id"] != json!(old)),
        "{heard:?}"
    );
    let heard = other.updates_within(QUIET);
    assert!(
        heard.iter().all(|u| u["session_id"] != json!(new)),
        "{heard:?}"
    );
}

/// The Session's Turns in a Snapshot, as `(text, status)` of each User Turn.
fn user_turns(snapshot: &Value) -> Vec<(String, String)> {
    snapshot["session"]["turns"]
        .as_array()
        .expect("turns")
        .iter()
        .filter_map(|turn| turn.get("User"))
        .map(|turn| {
            (
                turn["items"][0]["text"].as_str().expect("text").to_owned(),
                turn["status"].as_str().expect("status").to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_turn_survives_a_killed_client_and_is_resumed() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    let mut killed = home.client();
    let id = killed.open_new(&home);
    killed.attach(id);
    let reply = killed.submit(id, "survive marker");
    assert!(reply["Accepted"]["outcome"] == json!("UserTurn"), "{reply}");
    home.proxy.wait_for_connections(1);

    // The Client dies. Nothing is attached, but the turn is executing, so the root stays.
    drop(killed);
    // A short settle so the daemon has seen the hang-up when the next Client resumes; the
    // assertions below hold either way, they just exercise the Client-less root more surely.
    std::thread::sleep(Duration::from_millis(200));

    let mut resumed = home.client();
    resumed
        .open_resume(&home, id)
        .expect("the Session is still live");
    let snapshot = resumed.attach(id);
    // Still the same in-flight call: not recovered from disk (which would be `Ready` and would
    // start a second call).
    assert_eq!(
        user_turns(&snapshot),
        [("survive marker".to_owned(), "Submitting".to_owned())]
    );
    // A root closed and recovered from disk would resubmit the turn; give that time to show.
    std::thread::sleep(QUIET);
    assert_eq!(home.proxy.connections(), 1);
}

#[test]
fn a_turn_cut_off_by_a_daemon_restart_is_recovered_and_continued() {
    let home = Home::new();
    let mut old = home.spawn_daemon();
    let mut client = home.client();
    let id = client.open_new(&home);
    client.attach(id);
    client.submit(id, "restart marker");
    home.proxy.wait_for_connections(1);
    client.wait_until_stored(id);

    // What `/restart` comes to: the daemon stops, a new one starts. The stop is a crash, so the
    // daemon drains nothing.
    let status = old.terminate();
    assert!(!status.success(), "{status:?}");
    drop(client);
    let _new = home.spawn_daemon();

    let mut resumed = home.client();
    resumed
        .open_resume(&home, id)
        .expect("the Session is recovered from its log");
    let snapshot = resumed.attach(id);
    let turns = user_turns(&snapshot);
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].0, "restart marker");
    // The cut-off turn is not lost: the new daemon makes a fresh provider call for it.
    home.proxy.wait_for_connections(2);
}

/// Stores a root Session cut off with a shell call in its turn, as a daemon would have left it.
/// No test can get a call from a model, and opening this one takes the call to its approval.
fn store_a_cut_off_shell_call(home: &Home) -> uuid::Uuid {
    let origin = SessionOrigin::from_launch(&home.workspace).expect("origin");
    let project = Project::from_origin(&origin).expect("project");
    let store = SessionStore::new(home.config_dir(), project, origin);
    let mut live = LiveSession::start_mode(store, StartupSessionMode::New).expect("a Session");
    live.change(|draft| {
        add_turn(draft, "run it");
        draft.apply_certain_decider(|s| s.record_mode("code"));
        draft.start_assistant_turn().expect("an answer starts");
        draft
            .apply_decider(|s| {
                s.append_provider_tool_call("item", "call", "shell", r#"{"command":"touch ran"}"#)
            })
            .expect("a tool call");
        draft.apply_certain_decider(Session::await_tool_response);
    });
    live.flush_blocking_for_test()
        .expect("the Session is stored");
    live.session().id()
}

/// Stores an idle root whose Subagent a daemon stop cut off before its first answer, which
/// opening the root continues.
fn store_a_cut_off_subagent(home: &Home) -> uuid::Uuid {
    let origin = SessionOrigin::from_launch(&home.workspace).expect("origin");
    let project = Project::from_origin(&origin).expect("project");
    let store = SessionStore::new(home.config_dir(), project, origin);
    let mut live =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).expect("a Session");
    live.change(|draft| {
        add_turn(draft, "look into it");
        draft.apply_certain_decider(|s| s.record_mode("code"));
        draft.start_assistant_turn().expect("an answer starts");
        draft
            .apply_decider(|s| s.finalize_assistant_turn())
            .expect("it ends");
    });
    live.flush_blocking_for_test()
        .expect("the Session is stored");
    let id = live.session().id();
    let assignment = DelegatedAssignment {
        provenance: AssignmentProvenance::DelegatingAssistant,
        text: "look around".into(),
    };
    let mut child = SessionDraft::new(Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            id,
            "spawn".into(),
            "general".into(),
            None,
            assignment,
            "look".into(),
        ),
    ));
    child.apply_certain_decider(|s| s.record_mode("code"));
    let (child, _, _) = child.into_parts();
    LiveSession::start_child(store, child).expect("the Subagent is stored");
    id
}

/// The shell call of the Snapshot's last turn.
fn last_call(snapshot: &Value) -> &Value {
    let turns = snapshot["session"]["turns"].as_array().expect("turns");
    &turns.last().expect("a turn")["Assistant"]["items"][0]["Tool"]
}

/// Opens `id` and waits until its call waits for approval; returns the call's item id.
fn asked_to_approve(home: &Home, client: &mut harness::Conn, id: uuid::Uuid) -> Value {
    client.open_resume(home, id).expect("open");
    harness::eventually("the call waits for approval", || {
        let snapshot = client.attach(id);
        let call = last_call(&snapshot);
        call.to_string()
            .contains("AwaitingApproval")
            .then(|| call["id"].clone())
    })
}

#[test]
fn a_daemon_stop_leaves_a_parked_call_waiting_and_the_next_daemon_asks_again() {
    let home = Home::new();
    let id = store_a_cut_off_shell_call(&home);
    let mut old = home.spawn_daemon();
    let mut client = home.client();
    asked_to_approve(&home, &mut client, id);
    harness::eventually("the waiting call is saved", || {
        session_logs(&home)
            .contains("AwaitingApproval")
            .then_some(())
    });

    // The Client stays connected, so the stop is what drops its hold on the root.
    let status = old.terminate();
    assert!(!status.success(), "{status:?}");

    let logs = session_logs(&home);
    for ending in ["Interrupted", "Cancelled", "Settled", "Stopped"] {
        assert!(!logs.contains(ending), "{ending}: {logs}");
    }
    drop(client);
    let _new = home.spawn_daemon();
    let mut resumed = home.client();
    let call = asked_to_approve(&home, &mut resumed, id);
    // Approved, it runs and the turn goes on to a provider call.
    let reply = resumed.request(
        id,
        json!({ "ToolApproval": { "tool_item_id": call, "decision": { "Approve": { "note": null } } } }),
    );
    assert!(reply.get("Accepted").is_some(), "{reply}");
    home.proxy.wait_for_connections(1);
}

#[test]
fn a_daemon_with_no_credential_starts_and_its_session_says_how_to_sign_in() {
    let home = Home::new();
    let _daemon = home.spawn_daemon_without_credentials();
    let mut client = home.client();

    let id = client.open_new(&home);

    let snapshot = client.attach(id).to_string();
    assert!(snapshot.contains("miso auth openai"), "{snapshot}");
    assert!(snapshot.contains("/model"), "{snapshot}");
}

#[test]
fn shutdown_is_answered_and_the_daemon_exits_and_frees_the_lock_for_the_next() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let pid = daemon.pid();
    let mut client = home.client();
    client.open_new(&home);

    let answered = client.call("shutdown", json!({}));

    assert_eq!(answered, Ok(json!("Shutdown")));
    // The stop is a crash: a signal-style exit, nothing drained.
    let status = daemon.wait_exit();
    assert!(!status.success(), "{status:?}");
    // SAFETY: signal 0 only checks that the pid exists.
    let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
    assert!(!alive, "the daemon process {pid} is gone");
    // Its Instance Lock went with it, so the next daemon serves.
    let _next = home.spawn_daemon();
    let mut again = home.client();
    again.hello();
}

#[test]
fn after_a_shutdown_a_turnless_root_is_opened_new_and_a_root_with_a_turn_is_resumed() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let mut client = home.client();
    // One root has a turn (so a Session Log); the other has none.
    let with_turn = client.open_new(&home);
    client.attach(with_turn);
    client.submit(with_turn, "shutdown marker");
    home.proxy.wait_for_connections(1);
    client.wait_until_stored(with_turn);
    let mut turnless_client = home.client();
    let turnless = turnless_client.open_new(&home);
    turnless_client.attach(turnless);

    assert_eq!(client.call("shutdown", json!({})), Ok(json!("Shutdown")));
    daemon.wait_exit();
    drop((client, turnless_client));
    let _next = home.spawn_daemon();

    // A turnless root has no log to resume, so the Client opens a new one, as `/restart` does.
    let mut reconnected = home.client();
    assert!(
        reconnected.open_resume(&home, turnless).is_err(),
        "a root without turns is not on disk"
    );
    let fresh = reconnected.open_new(&home);
    assert_eq!(reconnected.attach(fresh)["session"]["id"], json!(fresh));
    // A root with a turn is found.
    reconnected
        .open_resume(&home, with_turn)
        .expect("the root with a turn is resumed");
    let snapshot = reconnected.attach(with_turn);
    assert_eq!(user_turns(&snapshot)[0].0, "shutdown marker");
}

/// An empty or relative `XDG_DATA_HOME` is ignored, as the XDG spec says.
#[test]
fn the_login_store_follows_an_absolute_xdg_data_home_on_every_os() {
    const LOGIN: &str = r#"{"openrouter": {"type": "api_key", "key": "sk-or-1"}}"#;
    for (xdg, follows) in [(None, true), (Some(""), false), (Some("relative"), false)] {
        let home = Home::new();
        home.write_auth_file(LOGIN);
        let data = tempfile::tempdir().expect("tempdir");
        let file = data.path().join("miso").join("auth.json");
        std::fs::create_dir(data.path().join("miso")).expect("create the store");
        std::fs::write(&file, LOGIN).expect("write auth.json");

        let output = home
            .miso_command()
            .env("XDG_DATA_HOME", xdg.map_or(data.path(), Path::new))
            .args(["auth", "logout", "openrouter"])
            .output()
            .expect("run miso auth");

        assert!(output.status.success(), "{output:?}");
        let logged_in = |file: &Path| {
            let stored = std::fs::read_to_string(file).expect("read auth.json");
            stored.contains("sk-or-1")
        };
        assert_eq!(logged_in(&file), !follows, "XDG_DATA_HOME={xdg:?}");
        assert_eq!(
            logged_in(&home.auth_file()),
            follows,
            "XDG_DATA_HOME={xdg:?}"
        );
    }
}

/// A server that ignores SIGTERM and end of input, and a helper that does the same. It never
/// answers, so the daemon is still connecting to it, which is the state the stop finds.
const STUBBORN_SERVER: &str = r#"
trap '' TERM HUP
sleep 300 </dev/null >/dev/null 2>&1 &
echo $! > "$PIDS/helper.pid"
echo $$ > "$PIDS/server.pid"
while :; do sleep 1; done
"#;

/// Kills what a failed test left behind, so no test leaves a server running.
struct Servers(std::path::PathBuf);

impl Servers {
    fn pid(&self, file: &str) -> Option<i32> {
        std::fs::read_to_string(self.0.join(file))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}

impl Drop for Servers {
    fn drop(&mut self) {
        for file in ["server.pid", "helper.pid"] {
            if let Some(pid) = self.pid(file).filter(|pid| alive(*pid)) {
                // SAFETY: both calls take two integers and touch no memory.
                unsafe {
                    libc::killpg(pid, libc::SIGKILL);
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe {
        libc::kill(pid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

/// Starts a daemon with the stubborn server configured, opens a root so the daemon starts the
/// server, stops the daemon with `stop`, and expects the server and its helper to be gone.
fn a_stop_ends_the_stubborn_server_and_its_helper(
    stop: impl FnOnce(&mut harness::Daemon, &mut harness::Conn),
) {
    let home = Home::new();
    let dir = home.scratch().join("servers");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("server.sh"), STUBBORN_SERVER).unwrap();
    home.append_config(&format!(
        "[mcp.servers.stubborn]\ncommand = \"/bin/sh\"\nargs = [\"{dir}/server.sh\"]\n\
         env = {{ PIDS = \"{dir}\", PATH = \"/usr/bin:/bin\" }}\nstartup_timeout_ms = 60000\n",
        dir = dir.display()
    ));
    let servers = Servers(dir);
    let mut daemon = home.spawn_daemon();
    let mut client = home.client();
    client.open_new(&home);
    let started = |file: &str| harness::eventually("the server starts", || servers.pid(file));
    let (server, helper) = (started("server.pid"), started("helper.pid"));
    assert!(alive(server) && alive(helper));

    stop(&mut daemon, &mut client);

    daemon.wait_exit();
    harness::eventually("the server is gone", || (!alive(server)).then_some(()));
    harness::eventually("its helper is gone", || (!alive(helper)).then_some(()));
}

#[test]
fn a_sigterm_ends_a_server_that_ignores_sigterm_and_its_helper() {
    a_stop_ends_the_stubborn_server_and_its_helper(|daemon, _| {
        let status = daemon.terminate();
        assert!(!status.success(), "{status:?}");
    });
}

#[test]
fn a_sigint_ends_a_server_that_ignores_sigterm_and_its_helper() {
    a_stop_ends_the_stubborn_server_and_its_helper(|daemon, _| {
        let status = daemon.interrupt();
        assert_eq!(status.code(), Some(130), "{status:?}");
    });
}

#[test]
fn a_shutdown_request_ends_a_server_that_ignores_sigterm_and_its_helper() {
    a_stop_ends_the_stubborn_server_and_its_helper(|_, client| {
        assert_eq!(client.call("shutdown", json!({})), Ok(json!("Shutdown")));
    });
}

/// Every Session Log of `home`, as text. Its config directory holds the Session Store.
fn session_logs(home: &Home) -> String {
    let mut dirs = vec![home.scratch().parent().unwrap().join("config")];
    let mut logs = String::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension != "toml")
            {
                logs.push_str(&String::from_utf8_lossy(&std::fs::read(path).unwrap()));
            }
        }
    }
    logs
}

/// Starts a daemon with a Subagent at work, runs a shell command that has a child of its own,
/// stops the daemon with `stop`, and expects both processes to be gone with no result of the call
/// or of the Subagent in the Session Logs. It is a User Shell Call, which needs no model, and runs
/// as the model's Shell Calls do.
fn a_stop_ends_a_running_shell_command(
    stop: impl FnOnce(&mut harness::Daemon, &mut harness::Conn),
) {
    let home = Home::new();
    let dir = home.scratch().join("shell");
    std::fs::create_dir(&dir).unwrap();
    // `Servers` kills whatever a failed test leaves of the two.
    let processes = Servers(dir.clone());
    let id = store_a_cut_off_subagent(&home);
    let mut daemon = home.spawn_daemon();
    let mut client = home.client();
    client.open_resume(&home, id).expect("open");
    client.attach(id);
    home.proxy.wait_for_connections(1);
    let command = format!(
        "/bin/sleep 300 & echo $! > {dir}/helper.pid; echo $$ > {dir}/server.pid; wait",
        dir = dir.display()
    );
    let reply = client.request(
        id,
        json!({ "SubmitShell": { "submission_id": uuid::Uuid::new_v4(), "command": command } }),
    );
    assert!(reply.get("Accepted").is_some(), "{reply}");
    let started = |file: &str| harness::eventually("the command runs", || processes.pid(file));
    let (shell, sleep) = (started("server.pid"), started("helper.pid"));
    assert!(alive(shell) && alive(sleep));
    harness::eventually("the running call is saved", || {
        session_logs(&home).contains("Running").then_some(())
    });

    stop(&mut daemon, &mut client);

    daemon.wait_exit();
    harness::eventually("the shell is gone", || (!alive(shell)).then_some(()));
    harness::eventually("its sleep is gone", || (!alive(sleep)).then_some(()));
    let logs = session_logs(&home);
    assert!(logs.contains("Running"), "{logs}");
    // Any result the old daemon logged for the killed shell would carry one of these.
    // The answer the test stored is the root's only finished turn.
    for settled in [
        "Settled",
        "Completed",
        "Interrupted",
        "Failed",
        "Cancelled",
        "DelegationOutcome",
    ] {
        assert!(!logs.contains(settled), "{settled}: {logs}");
    }
    // The next daemon takes the Subagent up again.
    drop(client);
    let _new = home.spawn_daemon();
    let mut resumed = home.client();
    resumed.open_resume(&home, id).expect("open");
    home.proxy.wait_for_connections(2);
}

#[test]
fn a_sigterm_ends_a_running_shell_command_and_leaves_its_call_running() {
    a_stop_ends_a_running_shell_command(|daemon, _| {
        let status = daemon.terminate();
        assert!(!status.success(), "{status:?}");
    });
}

#[test]
fn a_shutdown_request_ends_a_running_shell_command_and_leaves_its_call_running() {
    a_stop_ends_a_running_shell_command(|_, client| {
        assert_eq!(client.call("shutdown", json!({})), Ok(json!("Shutdown")));
    });
}

#[test]
fn a_second_daemon_is_refused_by_the_lock_before_it_reads_the_config() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    home.client();
    home.append_config("this is not toml");

    let mut second = home.spawn_daemon();

    assert!(!second.wait_exit().success());
    let diagnostics = home.diagnostics().tail();
    assert!(
        diagnostics.contains("another daemon holds"),
        "{diagnostics}"
    );
    assert!(
        !diagnostics.contains("failed to load config"),
        "{diagnostics}"
    );
}
