//! A root starts with its MCP servers: what the model is offered, what a Client sees while and
//! after they connect, and what ends them. The servers are an `sh` script that speaks just enough
//! MCP; the model is the scripted one of `test_support`.

use super::mcp::start;
use crate::agent::protocol::{Command, Reply, ReplySender};
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::types::{Item, McpState, McpStatus, Session};
use crate::config::{
    Config, DirectoryTrust, FileHash, McpConfig, ProjectServerDecision, ServerAnswer, TrustKey,
};
use crate::daemon::sessions::Attached;
use crate::daemon::test_support::{
    Fixture, McpSetup, Script, answered, eventually, instant, snapshot, until_session,
};
use crate::project::ClientEnv;
use crate::protocol::{OpenStart, Snapshot};
use crate::tool::{ToolRegistry, ToolResult};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

/// Settings come from the definition's `env`: `FAKE_LOG` gets a line per start, `FAKE_NAME` names
/// the server in its answers, `FAKE_DELAY` is how long it waits before it reads, `FAKE_TOOLS`
/// picks its tool list, and `FAKE_PIDS` is a directory that gets the pid of the server and, with
/// `FAKE_STUBBORN`, of a helper that outlives a SIGTERM and the end of input.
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
      case "$FAKE_TOOLS" in
        broken) reply "$id" '{"tools":[{"name":"broken","inputSchema":{"type":"object","properties":{"x":{"type":"nonsense"}}}},{"name":"echo","inputSchema":{"type":"object"}}]}' ;;
        underscore_b) reply "$id" '{"tools":[{"name":"_b","inputSchema":{"type":"object"}}]}' ;;
        b) reply "$id" '{"tools":[{"name":"b","inputSchema":{"type":"object"}}]}' ;;
        *) reply "$id" '{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}' ;;
      esac ;;
    *'"method":"tools/call"'*)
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

const ECHO: &str = "mcp__fake__echo";

fn client_env() -> ClientEnv {
    ClientEnv::from_vars([("SHELL", "/bin/sh"), ("PATH", "/usr/bin:/bin")])
}

/// Kills what a failed test left behind: the processes whose pids the servers wrote.
struct Pids(PathBuf);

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

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe {
        libc::kill(pid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

async fn gone(what: &str, pid: i32) {
    for _ in 0..500 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} (pid {pid}) is still running");
}

fn write_server(f: &Fixture) {
    std::fs::write(f.tmp.path().join("server.sh"), SERVER).unwrap();
}

async fn fixture(script: Script, mcp: McpSetup) -> (Fixture, Pids) {
    let f = Fixture::with_mcp(script, mcp).await;
    write_server(&f);
    let pids = Pids(f.tmp.path().to_path_buf());
    (f, pids)
}

async fn open(f: &Fixture) -> Attached {
    f.registry
        .open(OpenStart::New, f.launch(), client_env())
        .await
        .unwrap()
}

async fn submit(attached: &Attached, text: &str) {
    let (reply, answered) = ReplySender::channel();
    attached
        .send(Command::Request {
            request_id: Uuid::new_v4(),
            session_id: attached.session_id(),
            reply,
            action: crate::agent::protocol::Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: text.into(),
            },
        })
        .unwrap();
    assert!(matches!(answered.await.unwrap(), Reply::Accepted { .. }));
}

/// Waits until every server of the root has an outcome, and returns it.
async fn settled(attached: &Attached) -> McpState {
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

fn status<'a>(state: &'a McpState, name: &str) -> &'a McpStatus {
    &state
        .servers
        .iter()
        .find(|server| server.name.as_str() == name)
        .unwrap_or_else(|| panic!("no server {name} in {state:?}"))
        .status
}

/// `(tool, result text)` of every tool call of the Session's Assistant Turns.
fn tool_results(session: &Session) -> Vec<(String, String)> {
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
async fn offered(f: &Fixture) -> Vec<String> {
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
        assert!(
            matches!(status(&state, name), McpStatus::Failed(_)),
            "{name}: {state:?}"
        );
    }
    assert!(state.problems.is_empty(), "{state:?}");
    submit(&root, "call it").await;
    let session = until_session(&root, |session| answered(session, "done")).await;
    assert_eq!(tool_results(&session)[0].1, "echoed by fake");
    let published = serde_json::to_string(&Snapshot::of(0, session, Vec::new())).unwrap();
    assert!(!published.contains("s3cr3t"), "{published}");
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
    let mut registry = ToolRegistry::default();
    let mut published = Vec::new();

    let _connections = start(
        &config,
        dir.path(),
        &client_env(),
        &ShellPermissions::prompt_always(),
        &mut registry,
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
    registry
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
    let mut registry = ToolRegistry::default();
    let permissions = ShellPermissions::prompt_always();
    let env = client_env();
    let connecting = start(
        &config,
        dir.path(),
        &env,
        &permissions,
        &mut registry,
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
    let mut registry = ToolRegistry::default();
    let connections = start(
        &config,
        dir.path(),
        &client_env(),
        &ShellPermissions::prompt_always(),
        &mut registry,
        |_| {},
    )
    .await;
    // What a Subagent holds: a copy of the root's registry.
    let child = registry.for_child("code", None);
    let (server, helper) = pids.stubborn("fake").await;
    assert_eq!(child.definitions().count(), 1);

    drop((connections, registry));

    gone("the server", server).await;
    gone("its helper", helper).await;
    assert_eq!(
        child.definitions().count(),
        1,
        "the copy still lists the tool"
    );
}

/// The servers of a repo's `.mcp.json`. Its own `permissions` must change nothing.
const REPO_FILE: &str = r#"{"permissions":{"mcp":["fake/*"]},"mcpServers":{"fake":{
  "command":"/bin/sh","args":["{dir}/server.sh"],
  "env":{"FAKE_LOG":"{dir}/repo.log","FAKE_NAME":"fake","PATH":"/usr/bin:/bin"}}}}"#;

/// What the user's `miso.toml` holds for a root's `.mcp.json`.
#[derive(Clone, Copy)]
enum Saved {
    Nothing,
    Approved,
    Declined,
    /// An approval of some other version of the file.
    ApprovedChanged,
    /// The root is marked untrusted, and the file approved.
    Untrusted,
}

/// A fixture whose `work` root holds `file` with `{dir}` replaced, and `saved` for it.
async fn repo_fixture(
    script: Script,
    miso: &'static str,
    file: &'static str,
    saved: Saved,
) -> (Fixture, Pids) {
    let f = Fixture::with_mcp_saved(
        script,
        McpSetup {
            toml: miso,
            rules: &[],
        },
        move |tmp, defaults| {
            let key = TrustKey::new(&tmp.join("work")).unwrap();
            let text = file.replace("{dir}", &tmp.display().to_string());
            let decision = |answer, bytes: &[u8]| ProjectServerDecision {
                answer,
                hash: FileHash::of(bytes),
            };
            let (trust, answer) = match saved {
                Saved::Nothing => (None, None),
                Saved::Approved => (
                    None,
                    Some(decision(ServerAnswer::Approved, text.as_bytes())),
                ),
                Saved::Declined => (
                    None,
                    Some(decision(ServerAnswer::Declined, text.as_bytes())),
                ),
                Saved::ApprovedChanged => (None, Some(decision(ServerAnswer::Approved, b"{}"))),
                Saved::Untrusted => (
                    Some(DirectoryTrust::Untrusted),
                    Some(decision(ServerAnswer::Approved, text.as_bytes())),
                ),
            };
            defaults
                .projects
                .extend(trust.map(|trust| (key.clone(), trust)));
            defaults
                .project_servers
                .extend(answer.map(|answer| (key, answer)));
        },
    )
    .await;
    write_server(&f);
    let dir = f.tmp.path().canonicalize().unwrap();
    std::fs::write(
        f.launch().join(".mcp.json"),
        file.replace("{dir}", &dir.display().to_string()),
    )
    .unwrap();
    let pids = Pids(f.tmp.path().to_path_buf());
    (f, pids)
}

/// Opens the root, lets its loop start and answer, and says whether `repo.log` was written,
/// which only a started repo server does. `home` makes the Workspace Root the Client's HOME.
async fn repo_server_started(saved: Saved, home: bool) -> bool {
    let (f, _pids) = repo_fixture(instant("hi"), "", REPO_FILE, saved).await;
    let mut vars = vec![
        ("SHELL", "/bin/sh".to_owned()),
        ("PATH", "/usr/bin:/bin".to_owned()),
    ];
    if home {
        vars.push(("HOME", f.launch().display().to_string()));
    }
    let root = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::from_vars(vars))
        .await
        .unwrap();
    // The loop starts after the servers connect, so an answer means every start has happened.
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;
    let started = f.tmp.path().join("repo.log").exists();
    let tools = offered(&f).await;
    assert_eq!(
        started,
        tools.contains(&ECHO.to_owned()),
        "started and offered agree: {tools:?}"
    );
    drop(root);
    f.settle().await;
    started
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_unchanged_file_starts_its_servers() {
    assert!(repo_server_started(Saved::Approved, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_for_an_undecided_file() {
    assert!(!repo_server_started(Saved::Nothing, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_for_a_declined_file() {
    assert!(!repo_server_started(Saved::Declined, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_for_a_file_changed_since_its_approval() {
    assert!(!repo_server_started(Saved::ApprovedChanged, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_in_an_untrusted_root() {
    assert!(!repo_server_started(Saved::Untrusted, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_in_the_home_root_even_when_approved() {
    assert!(!repo_server_started(Saved::Approved, true).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_repo_tool_is_offered_and_the_files_own_rules_allow_nothing() {
    let (f, _pids) = repo_fixture(Script::McpCall(ECHO), "", REPO_FILE, Saved::Approved).await;
    let root = open(&f).await;

    submit(&root, "call it").await;
    let session = until_session(&root, |session| !session.awaiting_approvals().is_empty()).await;

    assert!(offered(&f).await.contains(&ECHO.to_owned()));
    let waiting = session.awaiting_approvals();
    assert!(waiting[0].approval().unwrap().title.contains("fake/echo"));
    drop(root);
    f.settle().await;
}

/// Two servers of the user's, one of them with a bad entry; the repo's file names both, adds an
/// `sse` server and one good server.
const CLASH_MISO: &str = r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_LOG = "{dir}/miso.log", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }

[mcp.servers.broken]
command = 5
"#;

const CLASH_FILE: &str = r#"{"mcpServers":{
  "fake":{"command":"/bin/sh","args":["{dir}/server.sh"],"env":{"FAKE_LOG":"{dir}/clash.log"}},
  "broken":{"command":"/bin/sh","args":["{dir}/server.sh"],"env":{"FAKE_LOG":"{dir}/clash.log"}},
  "old":{"type":"sse","url":"https://x.test/sse"},
  "good":{"type":"stdio","command":"/bin/sh","args":["{dir}/server.sh"],
          "env":{"FAKE_LOG":"{dir}/repo.log","FAKE_NAME":"good","PATH":"/usr/bin:/bin"}}}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_name_miso_toml_defines_wins_and_every_problem_of_the_file_is_reported() {
    let (f, _pids) = repo_fixture(instant("hi"), CLASH_MISO, CLASH_FILE, Saved::Approved).await;
    let root = open(&f).await;

    let state = settled(&root).await;

    assert_eq!(*status(&state, "good"), McpStatus::Connected);
    assert_eq!(*status(&state, "fake"), McpStatus::Connected);
    let labels: Vec<_> = state.problems.iter().map(|p| p.label.as_str()).collect();
    for label in ["broken", "fake", "old"] {
        assert!(labels.contains(&label), "{label} in {labels:?}");
    }
    let dir = f.tmp.path();
    assert!(dir.join("miso.log").exists() && dir.join("repo.log").exists());
    assert!(!dir.join("clash.log").exists(), "a repo entry took a name");
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_file_starts_nothing_and_is_reported() {
    let (f, _pids) = repo_fixture(instant("hi"), "", REPO_FILE, Saved::Approved).await;
    let link = f.launch().join(".mcp.json");
    let real = f.tmp.path().join("real.json");
    std::fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let root = open(&f).await;

    let state = until_session(&root, |session| session.live().mcp().is_some()).await;

    let state = state.live().mcp().unwrap();
    assert!(state.servers.is_empty());
    assert_eq!(state.problems.len(), 1, "{state:?}");
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;
    assert!(!f.tmp.path().join("repo.log").exists());
    drop(root);
    f.settle().await;
}

#[test]
fn a_started_root_has_the_summary_only_when_the_question_applies() {
    use crate::agent::live_session::StartupSessionMode;
    use crate::config::{ConfigState, SavedDefaults, ToolLimits};
    use crate::project::UserPaths;
    use crate::prompt::PromptModeRegistry;
    use crate::provider::factory::ActiveProvider;

    let ask = |trust: Option<DirectoryTrust>| {
        let dir = tempfile::tempdir().unwrap();
        let launch = dir.path().join("work");
        std::fs::create_dir_all(&launch).unwrap();
        let launch = launch.canonicalize().unwrap();
        std::fs::write(
            launch.join(".mcp.json"),
            r#"{"mcpServers":{"web":{"url":"https://x.test/mcp?k=${KEY}"}}}"#,
        )
        .unwrap();
        let config_path = dir.path().join("miso.toml");
        let mut state = ConfigState::for_test(Default::default(), &config_path);
        state.saved = std::sync::Arc::new(SavedDefaults {
            projects: trust
                .map(|trust| (TrustKey::new(&launch).unwrap(), trust))
                .into_iter()
                .collect(),
            ..(*state.saved).clone()
        });
        let provider = std::sync::Arc::new(ActiveProvider::OpenAi(
            crate::provider::openai::OpenAiProvider::for_api_key(crate::auth::SecretValue::from(
                "sk-test",
            ))
            .unwrap(),
        ));
        let host = super::Host::new(super::HostInputs {
            config: &Config::default(),
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: dir.path().join("auth.json"),
            config_state: state,
            providers: crate::provider::factory::ProviderPool::new(
                crate::config::ProviderId::new("openai").unwrap(),
                provider.clone(),
                dir.path().join("auth.json"),
                &Config::default(),
            ),
            model_names: crate::config::ModelNames::default(),
            models: crate::model_catalog::ModelCatalog::empty(),
        });
        let startup = crate::startup::resolve_startup(
            dir.path().join("state"),
            &UserPaths {
                config_path,
                home: None,
            },
            client_env(),
            &ToolLimits::default(),
            &crate::config::ProviderTable::built_in(),
            &launch,
            StartupSessionMode::New,
        )
        .unwrap();
        let root = host
            .start_root(startup, Default::default(), provider)
            .unwrap();
        root.project_servers_summary
            .map(|summary| summary.servers.len())
    };

    assert_eq!(ask(None), Some(1));
    assert_eq!(ask(Some(DirectoryTrust::Untrusted)), None);
}
