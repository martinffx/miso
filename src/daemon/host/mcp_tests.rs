//! A root starts with its MCP servers: what the model is offered, what a Client sees while and
//! after they connect, and what ends them. The servers are an `sh` script that speaks just enough
//! MCP; the model is the scripted one of `test_support`.

use crate::agent::agent_loop::{LoopConfig, LoopWiring, McpServers, run_agent_loop};
use crate::agent::command::Command;
use crate::agent::live_session::attach::Start;
use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::agent::protocol::{Action, Reply, ReplySender};
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::types::{Item, McpState, McpStatus, Session};
use crate::config::{Config, McpConfig};
use crate::daemon::sessions::Attached;
use crate::daemon::test_support::{
    Fixture, McpSetup, Script, answered, eventually, instant, snapshot, until_session,
};
use crate::project::{ClientEnv, Project, SessionOrigin};
use crate::protocol::{OpenStart, Snapshot};
use crate::session_store::SessionStore;
use crate::tool::{ToolRegistry, ToolResult};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Settings come from the definition's `env`: `FAKE_LOG` gets a line per start, `FAKE_NAME` names
/// the server in its answers, `FAKE_DELAY` is how long it waits before it reads, `FAKE_TOOLS`
/// picks its tool list, `FAKE_HOLD` is a file a tool call waits for (it writes `<file>.called`
/// first), `FAKE_LISTED` is a file written when its tools are listed, and `FAKE_PIDS` is a
/// directory that gets the pid of the server and, with `FAKE_STUBBORN`, of a helper that outlives
/// a SIGTERM and the end of input.
const SERVER: &str = r#"
[ -n "$FAKE_LOG" ] && echo started >> "$FAKE_LOG"
if [ -n "$FAKE_PIDS" ]; then echo $$ > "$FAKE_PIDS/$FAKE_NAME.pid"; fi
if [ -n "$FAKE_STUBBORN" ]; then
  trap '' TERM HUP
  sleep 300 >/dev/null 2>&1 &
  echo $! > "$FAKE_PIDS/$FAKE_NAME.helper"
fi
if [ -n "$FAKE_DELAY" ]; then sleep "$FAKE_DELAY"; fi
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=${line#*'"id":'}; id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      ver=${line#*'"protocolVersion":"'}; ver=${ver%%\"*}
      reply "$id" "{\"protocolVersion\":\"$ver\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"1\"}}" ;;
    *'"method":"tools/list"'*)
      if [ -n "$FAKE_LISTED" ]; then echo listed > "$FAKE_LISTED"; fi
      case "$FAKE_TOOLS" in
        broken) reply "$id" '{"tools":[{"name":"broken","inputSchema":{"type":"object","properties":{"x":{"type":"nonsense"}}}},{"name":"echo","inputSchema":{"type":"object"}}]}' ;;
        underscore_b) reply "$id" '{"tools":[{"name":"_b","inputSchema":{"type":"object"}}]}' ;;
        b) reply "$id" '{"tools":[{"name":"b","inputSchema":{"type":"object"}}]}' ;;
        *) reply "$id" '{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}' ;;
      esac ;;
    *'"method":"tools/call"'*)
      if [ -n "$FAKE_HOLD" ]; then
        echo called > "$FAKE_HOLD.called"
        until [ -e "$FAKE_HOLD" ]; do sleep 0.02; done
      fi
      reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"echoed by $FAKE_NAME\"}]}" ;;
  esac
done
"#;

/// A server `fake`, with every tool of it allowed by a `[permissions] mcp` rule.
const FAKE_ALLOWED: McpSetup = McpSetup {
    toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_LOG = "{dir}/fake.log", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }
"#,
    rules: &["fake/*"],
};

pub(super) const ECHO: &str = "mcp__fake__echo";

pub(super) fn client_env() -> ClientEnv {
    ClientEnv::from_vars([("SHELL", "/bin/sh"), ("PATH", "/usr/bin:/bin")])
}

/// Kills what a failed test left behind: the processes whose pids the servers wrote.
pub(super) struct Pids(pub(super) PathBuf);

impl Pids {
    fn pid(&self, file: &str) -> Option<i32> {
        std::fs::read_to_string(self.0.join(file))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// The pids of the server `name` and of its helper, once the script has written both.
    async fn stubborn(&self, name: &str) -> (i32, i32) {
        for _ in 0..500 {
            if let (Some(server), Some(helper)) = (
                self.pid(&format!("{name}.pid")),
                self.pid(&format!("{name}.helper")),
            ) {
                return (server, helper);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the server never wrote its pids");
    }
}

impl Drop for Pids {
    fn drop(&mut self) {
        for file in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let is_pid_file = name.ends_with(".pid") || name.ends_with(".helper");
            if let Some(pid) = self.pid(&name).filter(|pid| is_pid_file && alive(*pid)) {
                // SAFETY: both calls take two integers and touch no memory.
                unsafe {
                    libc::killpg(pid, libc::SIGKILL);
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
}

pub(super) fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe {
        libc::kill(pid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

pub(super) async fn gone(what: &str, pid: i32) {
    for _ in 0..500 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} (pid {pid}) is still running");
}

pub(super) fn write_server(f: &Fixture) {
    std::fs::write(f.tmp.path().join("server.sh"), SERVER).unwrap();
}

pub(super) async fn fixture(script: Script, mcp: McpSetup) -> (Fixture, Pids) {
    let f = Fixture::with_mcp(script, mcp).await;
    write_server(&f);
    let pids = Pids(f.tmp.path().to_path_buf());
    (f, pids)
}

pub(super) async fn open(f: &Fixture) -> Attached {
    f.registry
        .open(OpenStart::New, f.launch(), client_env())
        .await
        .unwrap()
}

/// Sends `action` to `session_id`, the root or one of its Subagents, and waits for its reply.
pub(super) async fn request(attached: &Attached, session_id: Uuid, action: Action) -> Reply {
    let (reply, answered) = ReplySender::channel();
    attached
        .send(Command::Request {
            request_id: Uuid::new_v4(),
            session_id,
            reply,
            action,
        })
        .unwrap();
    answered.await.unwrap()
}

pub(super) async fn submit(attached: &Attached, text: &str) {
    let action = Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: text.into(),
    };
    let reply = request(attached, attached.session_id(), action).await;
    assert!(matches!(reply, Reply::Accepted { .. }));
}

/// Waits until every server of the root has an outcome, and returns it.
pub(super) async fn settled(attached: &Attached) -> McpState {
    let session = until_session(attached, |session| {
        session.live().mcp().is_some_and(|state| {
            !state.servers.is_empty()
                && state
                    .servers
                    .iter()
                    .all(|server| server.status != McpStatus::Connecting)
        })
    })
    .await;
    (**session.live().mcp().unwrap()).clone()
}

pub(super) fn status<'a>(state: &'a McpState, name: &str) -> &'a McpStatus {
    &state
        .servers
        .iter()
        .find(|server| server.name.as_str() == name)
        .unwrap_or_else(|| panic!("no server {name} in {state:?}"))
        .status
}

/// `(tool, result text)` of every tool call of the Session's Assistant Turns.
pub(super) fn tool_results(session: &Session) -> Vec<(String, String)> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter())
        .filter_map(|item| match &**item {
            Item::Tool(tool) => Some((
                tool.name().to_owned(),
                match tool.result() {
                    Some(ToolResult::Completed { output }) => output.text.clone(),
                    Some(other) => format!("{other:?}"),
                    None => String::new(),
                },
            )),
            _ => None,
        })
        .collect()
}

/// The names of the tools in the last request the model got.
pub(super) async fn offered(f: &Fixture) -> Vec<String> {
    let requests = f.model.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
    body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_are_offered_to_the_model_and_a_call_returns_its_result() {
    let (f, _pids) = fixture(Script::McpCall(ECHO), FAKE_ALLOWED).await;
    let root = open(&f).await;

    submit(&root, "call it").await;
    let session = until_session(&root, |session| answered(session, "done")).await;

    assert_eq!(
        tool_results(&session),
        [(ECHO.to_owned(), "echoed by fake".to_owned())]
    );
    assert!(offered(&f).await.contains(&ECHO.to_owned()));
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_rule_lets_a_started_roots_call_run_without_a_prompt() {
    let (f, _pids) = fixture(Script::McpCall(ECHO), FAKE_ALLOWED).await;
    let root = open(&f).await;

    submit(&root, "call it").await;
    let session = until_session(&root, |session| answered(session, "done")).await;

    assert!(session.awaiting_approvals().is_empty());
    assert_eq!(tool_results(&session).len(), 1);
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_call_with_no_rule_waits_for_approval() {
    let no_rule = McpSetup {
        rules: &[],
        ..FAKE_ALLOWED
    };
    let (f, _pids) = fixture(Script::McpCall(ECHO), no_rule).await;
    let root = open(&f).await;

    submit(&root, "call it").await;
    let session = until_session(&root, |session| !session.awaiting_approvals().is_empty()).await;

    let waiting = session.awaiting_approvals();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].approval().unwrap().title.contains("fake/echo"));
    assert!(
        tool_results(&session)
            .iter()
            .all(|(_, text)| text.is_empty())
    );
    drop(root);
    f.settle().await;
}

/// `/reload` of an unchanged config. The root's loop gets it before any command sent after this.
pub(super) async fn reload(f: &Fixture) {
    f.registry
        .apply_reload(f.reloaded(Config::on_openai()))
        .await
        .unwrap();
}

fn starts(f: &Fixture) -> usize {
    std::fs::read_to_string(f.tmp.path().join("fake.log"))
        .unwrap()
        .lines()
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_is_offered_the_built_in_delegation_and_mcp_tools() {
    let (f, _pids) = fixture(instant("hi"), FAKE_ALLOWED).await;
    let root = open(&f).await;

    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;

    let tools = offered(&f).await;
    for name in ["read", "shell", "subagent", ECHO] {
        assert_eq!(
            tools.iter().filter(|tool| *tool == name).count(),
            1,
            "{name} in {tools:?}"
        );
    }
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_keeps_the_mcp_tools_and_the_running_server() {
    let (f, _pids) = fixture(instant("hi"), FAKE_ALLOWED).await;
    let root = open(&f).await;
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;
    let before = offered(&f).await;

    reload(&f).await;
    submit(&root, "again").await;
    until_session(&root, |session| {
        session.turns().len() == 4
            && session.turns().iter().skip(3).all(|turn| {
                turn.as_assistant()
                    .is_some_and(|turn| turn.ended_at().is_some())
            })
    })
    .await;

    assert_eq!(offered(&f).await, before);
    assert!(before.contains(&ECHO.to_owned()));
    assert_eq!(before.iter().filter(|tool| *tool == "subagent").count(), 1);
    assert_eq!(starts(&f), 1, "the server was not started again");
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_reload_a_call_a_config_rule_allows_reaches_the_same_server_without_a_prompt() {
    let (f, _pids) = fixture(Script::McpCall(ECHO), FAKE_ALLOWED).await;
    let root = open(&f).await;
    settled(&root).await;

    reload(&f).await;
    submit(&root, "call it").await;
    let session = until_session(&root, |session| {
        answered(session, "done") || !session.awaiting_approvals().is_empty()
    })
    .await;

    assert!(session.awaiting_approvals().is_empty(), "the rule was lost");
    assert_eq!(
        tool_results(&session),
        [(ECHO.to_owned(), "echoed by fake".to_owned())]
    );
    assert_eq!(starts(&f), 1, "the server was not started again");
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_reload_a_call_with_no_rule_still_waits_for_approval() {
    let no_rule = McpSetup {
        rules: &[],
        ..FAKE_ALLOWED
    };
    let (f, _pids) = fixture(Script::McpCall(ECHO), no_rule).await;
    let root = open(&f).await;
    settled(&root).await;

    reload(&f).await;
    submit(&root, "call it").await;
    let session = until_session(&root, |session| {
        answered(session, "done") || !session.awaiting_approvals().is_empty()
    })
    .await;

    assert_eq!(
        session.awaiting_approvals().len(),
        1,
        "{:?}",
        tool_results(&session)
    );
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_started_after_a_reload_uses_the_same_connection() {
    let (f, _pids) = fixture(Script::McpFromChild(ECHO), FAKE_ALLOWED).await;
    let root = open(&f).await;
    settled(&root).await;

    reload(&f).await;
    submit(&root, "delegate").await;
    let session = until_session(&root, |session| {
        session.live().children().front().is_some_and(|(_, child)| {
            tool_results(child)
                .iter()
                .any(|(_, result)| !result.is_empty())
        })
    })
    .await;

    assert_eq!(
        tool_results(&session.live().children()[0].1),
        [(ECHO.to_owned(), "echoed by fake".to_owned())]
    );
    assert_eq!(starts(&f), 1);
    drop(root);
    f.settle().await;
}

/// A server with a `tools` list, an `env` value that must never be published, and `FAKE_LOG`.
const DETAILED: McpSetup = McpSetup {
    toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
tools = ["echo"]
env = { FAKE_LOG = "{dir}/fake.log", FAKE_NAME = "fake", FAKE_SECRET = "s3cr3t-env", PATH = "/usr/bin:/bin" }
"#,
    rules: &["fake/*"],
};

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_server_publishes_its_source_target_and_tool_names_but_no_value() {
    use crate::config::ServerTarget;
    use crate::config::mcp::ServerSource;
    let (f, _pids) = fixture(instant("hi"), DETAILED).await;
    let root = open(&f).await;

    let state = settled(&root).await;

    let server = &state.servers[0];
    assert_eq!(server.status, McpStatus::Connected);
    assert_eq!(server.source, ServerSource::MisoToml);
    assert_eq!(server.tools, ["echo"]);
    assert!(!server.pending);
    let summary = server.summary.as_ref().unwrap();
    let dir = f.tmp.path().display().to_string();
    assert_eq!(
        summary.target,
        ServerTarget::Command {
            command: "/bin/sh".into(),
            args: vec![format!("{dir}/server.sh")],
        }
    );
    let mut entries = summary.entries.clone();
    entries.sort();
    assert_eq!(entries, ["FAKE_LOG", "FAKE_NAME", "FAKE_SECRET", "PATH"]);
    let published = format!("{state:?}{}", serde_json::to_string(&state).unwrap());
    assert!(!published.contains("s3cr3t-env"), "{published}");
    assert!(!published.contains("fake.log"), "{published}");
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_server_is_listed_and_no_process_starts() {
    use crate::agent::mcp_permissions::ServerName;
    let f = Fixture::with_mcp_saved(instant("hi"), FAKE_ALLOWED, |_, saved| {
        saved
            .disabled_servers
            .insert(ServerName::try_from("fake".to_owned()).unwrap());
    })
    .await;
    write_server(&f);
    let root = open(&f).await;

    let state = settled(&root).await;
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;

    assert_eq!(*status(&state, "fake"), McpStatus::Disabled);
    assert!(state.servers[0].tools.is_empty());
    assert!(state.servers[0].summary.is_some());
    assert!(!f.tmp.path().join("fake.log").exists(), "the server ran");
    assert!(!offered(&f).await.contains(&ECHO.to_owned()));
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_failed_server_does_not_stop_the_others_and_no_value_is_published() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }

[mcp.servers.gone]
command = "/nonexistent/s3cr3t-command"
args = ["s3cr3t-arg"]
env = { TOKEN = "s3cr3t-env" }

[mcp.servers.unset]
command = "/bin/sh"
env = { TOKEN = "${S3CR3T_UNSET}" }

[mcp.servers.web]
url = "http://127.0.0.1:9/mcp?key=s3cr3t-url"
headers = { Authorization = "s3cr3t-header" }
"#,
        rules: &["fake/*"],
    };
    let (f, _pids) = fixture(Script::McpCall(ECHO), setup).await;
    let root = open(&f).await;

    let state = settled(&root).await;

    assert_eq!(*status(&state, "fake"), McpStatus::Connected);
    for name in ["gone", "unset", "web"] {
        let McpStatus::Failed(reason) = status(&state, name) else {
            panic!("{name}: {state:?}");
        };
        // The target itself is published as written, but a reason quotes none of it.
        assert!(!reason.contains("s3cr3t"), "{reason}");
    }
    assert!(state.problems.is_empty(), "{state:?}");
    submit(&root, "call it").await;
    let session = until_session(&root, |session| answered(session, "done")).await;
    assert_eq!(tool_results(&session)[0].1, "echoed by fake");
    let published = serde_json::to_string(&Snapshot::of(0, session, Vec::new())).unwrap();
    for value in ["s3cr3t-env", "s3cr3t-header"] {
        assert!(!published.contains(value), "{published}");
    }
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_attaches_late_sees_statuses_and_problems() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }

[mcp.servers.bad]
args = []
"#,
        rules: &[],
    };
    let (f, _pids) = fixture(instant("hi"), setup).await;
    let first = open(&f).await;
    settled(&first).await;

    let late = f
        .registry
        .open(
            OpenStart::Resume {
                id: first.session_id(),
            },
            f.launch(),
            client_env(),
        )
        .await
        .unwrap();
    let on_the_wire =
        serde_json::to_string(&Snapshot::of(0, snapshot(&late).await, Vec::new())).unwrap();

    let received: Snapshot = serde_json::from_str(&on_the_wire).unwrap();
    let state = received.mcp.expect("the Snapshot carries the MCP state");
    assert_eq!(*status(&state, "fake"), McpStatus::Connected);
    assert!(
        state.problems.iter().any(|problem| problem.label == "bad"),
        "{state:?}"
    );
    drop((first, late));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_sent_while_connecting_runs_afterwards() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", FAKE_DELAY = "1", PATH = "/usr/bin:/bin" }
"#,
        rules: &[],
    };
    let (f, _pids) = fixture(instant("hello"), setup).await;
    let root = open(&f).await;
    until_session(&root, |session| {
        session
            .live()
            .mcp()
            .is_some_and(|state| *status(state, "fake") == McpStatus::Connecting)
    })
    .await;

    submit(&root, "hi there").await;
    let session = until_session(&root, |session| answered(session, "hello")).await;

    let state = session.live().mcp().unwrap();
    assert_eq!(*status(state, "fake"), McpStatus::Connected);
    assert!(
        offered(&f).await.contains(&ECHO.to_owned()),
        "the first request already had the tools"
    );
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_uses_the_same_connection() {
    let (f, _pids) = fixture(Script::McpFromChild(ECHO), FAKE_ALLOWED).await;
    let root = open(&f).await;

    submit(&root, "delegate").await;
    // The child runs in the background, so the root can answer before the child's call ends.
    let session = until_session(&root, |session| {
        session.live().children().front().is_some_and(|(_, child)| {
            tool_results(child)
                .iter()
                .any(|(_, result)| !result.is_empty())
        })
    })
    .await;

    assert_eq!(
        tool_results(&session.live().children()[0].1),
        [(ECHO.to_owned(), "echoed by fake".to_owned())]
    );
    let starts = std::fs::read_to_string(f.tmp.path().join("fake.log")).unwrap();
    assert_eq!(
        starts.lines().count(),
        1,
        "one server for the root and its child"
    );
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_schema_drops_only_that_tool() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", FAKE_TOOLS = "broken", PATH = "/usr/bin:/bin" }
"#,
        rules: &[],
    };
    let (f, _pids) = fixture(instant("hi"), setup).await;
    let root = open(&f).await;
    let state = settled(&root).await;

    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;

    assert_eq!(*status(&state, "fake"), McpStatus::Connected);
    assert!(
        state
            .problems
            .iter()
            .any(|problem| problem.label == "mcp__fake__broken"),
        "{state:?}"
    );
    let tools = offered(&f).await;
    assert!(tools.contains(&ECHO.to_owned()));
    assert!(!tools.contains(&"mcp__fake__broken".to_owned()));
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_servers_nothing_is_published_and_the_root_starts_at_once() {
    let f = Fixture::new(instant("hi")).await;
    let root = open(&f).await;

    submit(&root, "hi").await;
    let session = until_session(&root, |session| answered(session, "hi")).await;

    assert!(session.live().mcp().is_none());
    assert!(
        offered(&f)
            .await
            .iter()
            .all(|tool| !tool.starts_with("mcp__"))
    );
    drop(root);
    f.settle().await;
}

fn config_in(dir: &Path, toml: &str) -> McpConfig {
    let path = dir.join("config.toml");
    std::fs::write(&path, toml.replace("{dir}", &dir.display().to_string())).unwrap();
    Config::load_from(&path, &crate::config::ModelNames::default())
        .unwrap()
        .mcp
}

/// The tool names two servers get when `a` answers `a_delay` seconds late and `a_` `other_delay`.
async fn names_with_delays(a_delay: &str, other_delay: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("server.sh"), SERVER).unwrap();
    // Server `a` with the tool `_b` and server `a_` with the tool `b` both become `mcp__a___b`.
    let config = config_in(
        dir.path(),
        &format!(
            r#"
[mcp.servers.a]
command = "/bin/sh"
args = ["{{dir}}/server.sh"]
env = {{ FAKE_NAME = "a", FAKE_TOOLS = "underscore_b", FAKE_DELAY = "{a_delay}", PATH = "/usr/bin:/bin" }}

[mcp.servers.a_]
command = "/bin/sh"
args = ["{{dir}}/server.sh"]
env = {{ FAKE_NAME = "a_", FAKE_TOOLS = "b", FAKE_DELAY = "{other_delay}", PATH = "/usr/bin:/bin" }}
"#
        ),
    );
    let mut published = Vec::new();

    let servers = McpServers::start(
        Arc::default(),
        ShellPermissions::prompt_always(),
        config.into(),
        Default::default(),
        dir.path(),
        &client_env(),
        |state| published.push(state),
    )
    .await;

    assert_eq!(published.len(), 2, "connecting, then the outcome");
    assert!(
        published[0]
            .servers
            .iter()
            .all(|server| server.status == McpStatus::Connecting)
    );
    assert!(
        published[1]
            .servers
            .iter()
            .all(|server| server.status == McpStatus::Connected)
    );
    servers
        .registry()
        .definitions()
        .map(|definition| definition.name.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn clashing_tool_names_do_not_depend_on_which_server_answers_first() {
    let a_first = names_with_delays("0", "0.7").await;
    let a_last = names_with_delays("0.7", "0").await;

    assert_eq!(a_first, a_last);
    assert_eq!(a_first[0], "mcp__a___b");
    assert!(a_first[1].starts_with("mcp__a___b_"), "{a_first:?}");
    assert_ne!(a_first[0], a_first[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_closed_while_its_servers_connect_ends_them_with_their_helpers() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", FAKE_DELAY = "1", FAKE_STUBBORN = "1", FAKE_PIDS = "{dir}", PATH = "/usr/bin:/bin" }
"#,
        rules: &[],
    };
    let (f, pids) = fixture(instant("hi"), setup).await;
    let root = open(&f).await;
    let (server, helper) = pids.stubborn("fake").await;
    assert!(alive(server) && alive(helper));

    // Nobody holds the root, so it closes as soon as its loop starts, which is after connecting.
    drop(root);

    eventually("the root stops", || f.roots().is_empty()).await;
    gone("the server", server).await;
    gone("its helper", helper).await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_is_dropped_while_connecting_ends_its_servers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("server.sh"), SERVER).unwrap();
    let pids = Pids(dir.path().to_path_buf());
    let config = config_in(
        dir.path(),
        r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", FAKE_DELAY = "30", FAKE_STUBBORN = "1", FAKE_PIDS = "{dir}", PATH = "/usr/bin:/bin" }
"#,
    );
    let env = client_env();
    let connecting = McpServers::start(
        Arc::default(),
        ShellPermissions::prompt_always(),
        config.into(),
        Default::default(),
        dir.path(),
        &env,
        |_| {},
    );

    // What aborting the root's task does to a start that has not finished.
    let timed_out = tokio::time::timeout(Duration::from_millis(600), connecting).await;

    assert!(timed_out.is_err(), "the server was still connecting");
    let (server, helper) = pids.stubborn("fake").await;
    gone("the server", server).await;
    gone("its helper", helper).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registry_copy_does_not_keep_the_servers_alive_past_the_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("server.sh"), SERVER).unwrap();
    let pids = Pids(dir.path().to_path_buf());
    let config = config_in(
        dir.path(),
        r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_NAME = "fake", FAKE_STUBBORN = "1", FAKE_PIDS = "{dir}", PATH = "/usr/bin:/bin" }
"#,
    );
    let servers = McpServers::start(
        Arc::default(),
        ShellPermissions::prompt_always(),
        config.into(),
        Default::default(),
        dir.path(),
        &client_env(),
        |_| {},
    )
    .await;
    // What a Subagent holds: a copy of the root's registry.
    let child = servers.registry().for_child("code", None);
    let (server, helper) = pids.stubborn("fake").await;
    assert_eq!(child.definitions().count(), 1);

    drop(servers);

    gone("the server", server).await;
    gone("its helper", helper).await;
    assert_eq!(
        child.definitions().count(),
        1,
        "the copy still lists the tool"
    );
}

/// Aborts a loop once its server, which starts after `delay` seconds, has `reached` a status.
async fn abort_a_loop_at(delay: &str, reached: McpStatus) {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    std::fs::write(dir.path().join("server.sh"), SERVER).unwrap();
    let pids = Pids(dir.path().to_path_buf());
    let config = config_in(
        dir.path(),
        &format!(
            r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{{dir}}/server.sh"]
env = {{ FAKE_NAME = "fake", FAKE_DELAY = "{delay}", FAKE_STUBBORN = "1", FAKE_PIDS = "{{dir}}", PATH = "/usr/bin:/bin" }}
"#
        ),
    );
    let origin = SessionOrigin::from_launch(dir.path()).unwrap();
    let store = SessionStore::new(
        dir.path().join("state"),
        Project::from_origin(&origin).unwrap(),
        origin,
    )
    .keeping(&dir);
    let live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let feed = live.feed_handle();
    let provider = crate::provider::openai::OpenAiProvider::for_api_key("sk-test".into()).unwrap();
    let (_commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut wiring = LoopWiring::default();
    wiring.mcp = config.into();
    wiring.env = client_env();
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring,
        ..LoopConfig::new(
            command_rx,
            provider,
            live,
            Arc::new(ToolRegistry::default()),
        )
    }));
    let (server, helper) = pids.stubborn("fake").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Start::Snapshot { session, .. } = feed.attach(None).await.unwrap().start else {
                unreachable!("a feed attached with no seq starts from a snapshot");
            };
            if session
                .live()
                .mcp()
                .is_some_and(|state| *status(state, "fake") == reached)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the server reaches the status");
    assert!(alive(server) && alive(helper));

    run.abort();

    assert!(run.await.unwrap_err().is_cancelled());
    gone("the server", server).await;
    gone("its helper", helper).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_aborted_loop_ends_its_servers() {
    abort_a_loop_at("0", McpStatus::Connected).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loop_aborted_while_its_servers_connect_ends_them() {
    abort_a_loop_at("30", McpStatus::Connecting).await;
}
